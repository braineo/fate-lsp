use crate::digest::Fit;
use std::collections::{HashMap, HashSet};

use ropey::Rope;
use tokio::time::{Duration, Instant};
use url::Url;

use crate::config::ServerRef;
use crate::wire::{Diag, Pos};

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
    pub sent_at: Option<Instant>,
    pub edited_at: Option<Instant>,
    /// How long after an edit Emacs would not show diagnostics.
    pub hold: Duration,
    /// All the semantic tokens of a server that cannot give those of a few
    /// lines, and the version of the text they belong to.
    pub tokens: Option<(usize, i32, Vec<crate::digest::Token>)>,
}

/// Whether `c` is part of an identifier.
pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Document {
    /// Whether the configuration lets `server` serve `feature` for this document.
    pub fn allows(&self, server: usize, feature: &str) -> bool {
        // Pushed and pulled diagnostics are one feature to the user.
        let feature = if feature == crate::caps::PULL_DIAGNOSTICS {
            crate::caps::DIAGNOSTICS
        } else {
            feature
        };
        self.filters.get(&server).is_some_and(|f| f.allows(feature))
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
            edited_at: None,
            hold: Duration::ZERO,
            tokens: None,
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
