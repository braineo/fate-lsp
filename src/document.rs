use crate::results::Fit;
use std::collections::{HashMap, HashSet, VecDeque};

use ropey::Rope;
use tokio::time::{Duration, Instant};
use url::Url;

use crate::caps::Feature;
use crate::config::ServerRef;
use crate::wire::{Diag, Pos};

/// From a line to another, which is not included.
pub type Lines = (u32, u32);

/// Diagnostics in one message. Emacs stops while it draws them, which is felt
/// when they are thousands; and for each message Flymake goes through all it
/// has, so that small parts take longer in all.
const PART: usize = 600;

fn in_lines(items: &[Diag], lines: Lines) -> impl Iterator<Item = &Diag> {
    items
        .iter()
        .filter(move |d| (lines.0..lines.1).contains(&d.start.0))
}

pub struct Document {
    pub path: String,
    pub uri: Url,
    pub language: String,
    pub version: i32,
    pub text: Rope,
    /// Servers configured for this document, in priority order.
    pub servers: Vec<usize>,
    /// Per-language feature filter of each server in `servers`.
    pub filters: HashMap<usize, ServerRef>,
    /// Configured servers that could not be started: (name, reason).
    pub unavailable: Vec<(String, String)>,
    /// Servers that have received didOpen.
    pub opened_on: HashSet<usize>,
    /// By server and whether they were pulled: a server may push some and
    /// hand out others on request (rust-analyzer: cargo's, and its own).
    pub diagnostics: HashMap<(usize, bool), Vec<Diag>>,
    /// Diagnostics exactly as each server sent them, for code action requests.
    pub raw_diagnostics: HashMap<(usize, bool), Vec<serde_json::Value>>,
    /// textDocument/diagnostic requests in flight: server -> request id.
    pub pulling: HashMap<usize, i64>,
    /// What Emacs has, by server.
    pub sent_diagnostics: HashMap<usize, Vec<Diag>>,
    /// When the last round of sending began.
    pub sent_at: Option<Instant>,
    /// What is left of the round: lines, and whether they are sent even if
    /// Emacs was told the same.
    pub parts: VecDeque<(Lines, bool)>,
    /// Lines from here on have moved in Emacs since it was told of them.
    pub moved: Option<u32>,
    /// The first line in view, or that of the last edit.
    pub view: u32,
    pub edited_at: Option<Instant>,
    /// How long after an edit Emacs would not show diagnostics.
    pub hold: Duration,
    /// All the semantic tokens of a server that cannot give those of a few
    /// lines, and the version of the text they belong to.
    pub tokens: Option<(usize, i32, Vec<crate::results::Token>)>,
    /// The code lenses, by server, and the version of the text they belong
    /// to. They get their command when they come into view.
    pub lenses: Option<(i32, Vec<(usize, serde_json::Value)>)>,
}

/// Whether `c` is part of an identifier.
pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Document {
    /// Whether the configuration lets `server` serve `feature` for this document.
    pub fn allows(&self, server: usize, feature: Feature) -> bool {
        self.filters.get(&server).is_some_and(|f| f.allows(feature))
    }

    /// What `server` says of the document now, in the order of the text.
    fn diagnostics_of(&self, server: usize) -> Vec<Diag> {
        let mut items: Vec<Diag> = [false, true]
            .iter()
            .filter_map(|pulled| self.diagnostics.get(&(server, *pulled)))
            .flatten()
            .cloned()
            .collect();
        items.sort_by_key(|d| d.start);
        items
    }

    /// The text moved below `line`, so what Emacs draws there did too.
    pub fn moved_from(&mut self, line: u32) {
        let forced = self.parts.drain(..).filter(|(_, forced)| *forced);
        let first = forced.map(|((from, _), _)| from).chain(self.moved).min();
        self.moved = Some(first.map_or(line, |first| first.min(line)));
    }

    /// Plan a round: the parts of the text Emacs has to be told of, from the
    /// one in view on.
    fn plan_parts(&mut self, now: &[(usize, Vec<Diag>)]) {
        let mut starts: Vec<u32> = now.iter().flat_map(|(_, d)| d).map(|d| d.start.0).collect();
        starts.sort_unstable();
        let mut cuts = vec![0];
        let mut at = PART;
        // The last part may be half as long again rather than leave a few.
        while at + PART / 2 < starts.len() {
            let line = starts[at];
            if line > *cuts.last().expect("starts with one") {
                cuts.push(line);
            }
            at += PART;
        }
        cuts.push(u32::MAX);
        let mut parts: VecDeque<(Lines, bool)> = cuts
            .windows(2)
            .map(|cut| {
                let forced = self.moved.is_some_and(|line| line < cut[1]);
                ((cut[0], cut[1]), forced)
            })
            .collect();
        let seen = parts.iter().position(|(lines, _)| self.view < lines.1);
        parts.rotate_left(seen.unwrap_or(0));
        self.moved = None;
        self.parts = parts;
    }

    /// The next part Emacs has to be told of: its lines, and what each server
    /// that has something else there has there now.
    #[allow(clippy::type_complexity)]
    pub fn next_part(&mut self, at: Instant) -> Option<(Lines, Vec<(usize, Vec<Diag>)>)> {
        let now: Vec<(usize, Vec<Diag>)> = self
            .servers
            .iter()
            .map(|id| (*id, self.diagnostics_of(*id)))
            .collect();
        if self.parts.is_empty() {
            self.plan_parts(&now);
            self.sent_at = Some(at);
        }
        while let Some((lines, forced)) = self.parts.pop_front() {
            let mut changed = vec![];
            for (id, items) in &now {
                let sent = self.sent_diagnostics.entry(*id).or_default();
                if in_lines(items, lines).eq(in_lines(sent, lines)) {
                    continue;
                }
                let part: Vec<Diag> = in_lines(items, lines).cloned().collect();
                sent.retain(|d| !(lines.0..lines.1).contains(&d.start.0));
                sent.extend(part.iter().cloned());
                sent.sort_by_key(|d| d.start);
                changed.push((*id, part));
            }
            if forced || !changed.is_empty() {
                return Some((lines, changed));
            }
        }
        None
    }

    /// Whether Emacs knows all there is.
    pub fn told(&self) -> bool {
        self.parts.is_empty()
            && self.servers.iter().all(|id| {
                let sent = self.sent_diagnostics.get(id).map_or(&[][..], Vec::as_slice);
                self.diagnostics_of(*id) == sent
            })
    }

    fn line(&self, line: u32) -> usize {
        (line as usize).min(self.text.len_lines().saturating_sub(1))
    }

    /// Char index of an editor position, clamped into the document.
    pub fn char_idx(&self, pos: Pos) -> usize {
        let line = self.line(pos.0);
        let start = self.text.line_to_byte(line);
        let len = self.text.line(line).len_bytes();
        self.text.byte_to_char(start + (pos.1 as usize).min(len))
    }

    /// Editor position -> LSP (line, character) in the server's encoding.
    pub fn to_lsp(&self, pos: Pos, utf8: bool) -> (u32, u32) {
        let line = self.line(pos.0);
        if utf8 {
            return (
                line.fit(),
                pos.1.min(self.text.line(line).len_bytes().fit()),
            );
        }
        let cu = |c| self.text.char_to_utf16_cu(c);
        (
            line.fit(),
            (cu(self.char_idx(pos)) - cu(self.text.line_to_char(line))).fit(),
        )
    }

    /// LSP (line, character) in the server's encoding -> editor position.
    // Named as the pair of `to_lsp`.
    #[allow(clippy::wrong_self_convention)]
    pub fn from_lsp(&self, line: u32, character: u32, utf8: bool) -> Pos {
        let line = self.line(line);
        let len = self.text.line(line).len_bytes();
        if utf8 {
            return (line.fit(), (character as usize).min(len).fit());
        }
        let start = self.text.line_to_char(line);
        let cu = self.text.char_to_utf16_cu(start) + character as usize;
        let c = self.text.utf16_cu_to_char(cu.min(self.text.len_utf16_cu()));
        let col = self
            .text
            .char_to_byte(c)
            .saturating_sub(self.text.line_to_byte(line));
        (line.fit(), col.min(len).fit())
    }

    pub fn apply(&mut self, start: Pos, end: Pos, text: &str) {
        let (a, b) = (self.char_idx(start), self.char_idx(end));
        let (a, b) = (a.min(b), a.max(b));
        self.text.remove(a..b);
        self.text.insert(a, text);
    }

    /// Identifier characters immediately before `pos`: (start position, text).
    pub fn prefix(&self, pos: Pos) -> (Pos, String) {
        let end = self.char_idx(pos);
        let mut start = end;
        while start > 0 {
            let c = self.text.char(start - 1);
            if !is_word(c) {
                break;
            }
            start -= 1;
        }
        let prefix = self.text.slice(start..end).to_string();
        ((pos.0, pos.1.saturating_sub(prefix.len().fit())), prefix)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Document {
        Document {
            path: "/t".into(),
            uri: Url::parse("file:///t").unwrap(),
            language: "x".into(),
            version: 0,
            text: Rope::from_str(text),
            servers: vec![],
            filters: HashMap::new(),
            unavailable: vec![],
            opened_on: HashSet::new(),
            diagnostics: HashMap::new(),
            raw_diagnostics: HashMap::new(),
            pulling: HashMap::new(),
            sent_diagnostics: HashMap::new(),
            sent_at: None,
            parts: VecDeque::new(),
            moved: None,
            view: 0,
            edited_at: None,
            hold: Duration::ZERO,
            tokens: None,
            lenses: None,
        }
    }

    #[test]
    fn positions_round_trip_through_utf16() {
        // "é" is 2 UTF-8 bytes / 1 UTF-16 unit; "😀" is 4 bytes / 2 units.
        let d = doc("ab\né😀x = 1\n");
        assert_eq!(d.to_lsp((1, 6), false), (1, 3));
        assert_eq!(d.from_lsp(1, 3, false), (1, 6));
        assert_eq!(d.to_lsp((1, 6), true), (1, 6));
        // Out-of-range input clamps instead of panicking.
        assert_eq!(d.from_lsp(99, 99, false).0, 2);
        assert_eq!(d.to_lsp((1, 999), false), (1, 9));
    }

    #[test]
    fn edits_and_prefix() {
        let mut d = doc("let x = foo;\n");
        d.apply((0, 8), (0, 11), "self.na");
        assert_eq!(d.text.to_string(), "let x = self.na;\n");
        assert_eq!(d.prefix((0, 15)), ((0, 13), "na".to_string()));
        assert_eq!(d.prefix((0, 13)), ((0, 13), String::new()));
    }
}
