//! textDocument/completion and completionItem/resolve.

use serde_json::{Value, json};

use super::Session;
use super::language_features::Request;
use crate::caps::{COMPLETION, feature};
use crate::completion::{self, Candidate};
use crate::digest::Fit;
use crate::server::Pending;
use crate::wire::{Pos, ToEmacs};

/// Completion of one word. What servers answered for its first characters is
/// kept and filtered again as more are typed; they are not asked again, and
/// a request still in flight is left to finish. A slow server would
/// otherwise never get to answer someone who types.
pub(super) struct Round {
    /// The request of Emacs to answer, the latest for this word.
    id: u64,
    pub(super) path: String,
    version: i32,
    start: Pos,
    /// Where the cursor is.
    end: Pos,
    prefix: String,
    pub(super) parts: Vec<Part>,
    /// What matches `prefix`; resolve looks candidates up here.
    candidates: Vec<Candidate>,
    /// Whether nothing but this word was edited since the servers were asked.
    current: bool,
}

/// One server's part in a completion round.
pub(super) struct Part {
    pub(super) server: usize,
    /// Its commit characters for all its items.
    commit: Value,
    /// The request in flight, and where the cursor was when it was sent.
    waiting: Option<(i64, Pos)>,
    answer: Option<Answer>,
}

struct Answer {
    result: Value,
    /// Where the cursor was when it was asked for.
    asked: Pos,
    /// More typing can bring candidates that are not in it.
    incomplete: bool,
}

impl Round {
    /// Follow an edit: `end` moves with what is typed into the word after the
    /// place servers were asked about, and any other edit outdates the round.
    pub(super) fn edited(&mut self, path: &str, start: Pos, end: Pos, text: &str) {
        let asked = self
            .parts
            .iter()
            .flat_map(|s| [s.waiting.map(|w| w.1), s.answer.as_ref().map(|a| a.asked)])
            .flatten()
            .max();
        self.current &= path == self.path
            && asked.is_some_and(|asked| asked <= start)
            && start <= end
            && end <= self.end
            && text.chars().all(crate::document::is_word);
        if self.current {
            let typed: u32 = text.len().fit();
            self.end.1 = self.end.1 - (end.1 - start.1) + typed;
        }
    }

    fn is_waiting(&self) -> bool {
        self.parts.iter().any(|s| s.waiting.is_some())
    }
}

impl Session {
    pub(super) fn complete(&mut self, path: String, version: i32, pos: Pos, id: u64) {
        let Some(doc) = self.docs.get(&path).filter(|d| d.version == version) else {
            return self.end_round();
        };
        let (start, prefix) = doc.prefix(pos);
        let same_word = |r: &Round| r.current && r.path == path && r.start == start && r.end == pos;
        let mut kept = None;
        if self.round.as_ref().is_some_and(same_word)
            && let Some(mut round) = self.round.take()
        {
            round.prefix.clone_from(&prefix);
            self.fill(&mut round);
            // With every answer in and nothing left that matches, ask again.
            if round.is_waiting() || !round.candidates.is_empty() {
                kept = Some(round);
            }
        }
        self.end_round();
        let mut round = kept.unwrap_or_else(|| Round {
            id,
            path: path.clone(),
            version,
            start,
            end: pos,
            prefix,
            parts: vec![],
            candidates: vec![],
            current: true,
        });
        (round.id, round.version) = (id, version);

        let doc = &self.docs[&path];
        let before = doc
            .char_idx(pos)
            .checked_sub(1)
            .map(|i| doc.text.char(i).to_string());
        let providers = self.providers(doc, COMPLETION);
        round
            .parts
            .retain(|s| providers.iter().any(|(server, ..)| *server == s.server));
        for (server, _, options) in providers {
            let known = round.parts.iter().position(|s| s.server == server);
            let context = if let Some(at) = known {
                let part = &round.parts[at];
                if part.waiting.is_some() || part.answer.as_ref().is_some_and(|a| !a.incomplete) {
                    continue;
                }
                json!({"triggerKind": 3})
            } else if !round.prefix.is_empty() {
                json!({"triggerKind": 1})
            } else if let Some(c) = before.as_ref().filter(|c| {
                options["triggerCharacters"]
                    .as_array()
                    .is_some_and(|t| t.iter().any(|x| x.as_str() == Some(c.as_str())))
            }) {
                json!({"triggerKind": 2, "triggerCharacter": c})
            } else {
                continue;
            };
            let at = known.unwrap_or_else(|| {
                round.parts.push(Part {
                    server,
                    commit: options["allCommitCharacters"].clone(),
                    waiting: None,
                    answer: None,
                });
                round.parts.len() - 1
            });
            self.ask(&mut round, at, &context);
        }
        // A list that is being asked for again is not sent twice: Emacs
        // narrows the one it has until the answer comes.
        if !round.is_waiting()
            || round
                .parts
                .iter()
                .any(|s| s.waiting.is_none() && s.answer.is_some())
        {
            self.send_completion(&round);
        }
        self.round = Some(round);
    }

    /// Forget the current round and stop the servers still working on it.
    pub(super) fn end_round(&mut self) {
        for part in self.round.take().into_iter().flat_map(|r| r.parts) {
            if let Some((request, _)) = part.waiting {
                self.servers[part.server].cancel(request);
            }
        }
    }

    /// Ask the server of the part at index `at` for candidates at the cursor.
    fn ask(&mut self, round: &mut Round, at: usize, context: &Value) {
        let part = &mut round.parts[at];
        let doc = &self.docs[&round.path];
        let (line, character) = doc.to_lsp(round.end, self.servers[part.server].utf8);
        let params = json!({"textDocument": {"uri": doc.uri.as_str()}, "position": {"line": line, "character": character}, "context": context});
        let request = self.servers[part.server].request(
            "textDocument/completion",
            params,
            Pending::Completion,
        );
        part.waiting = Some((request, round.end));
    }

    pub(super) fn completion_response(&mut self, server: usize, request: i64, message: &mut Value) {
        let Some(mut round) = self.round.take() else {
            return;
        };
        let found = round.parts.iter_mut().enumerate().find_map(|(at, s)| {
            let (_, asked) = s
                .waiting
                .take_if(|w| s.server == server && w.0 == request)?;
            Some((at, asked))
        });
        if let Some((at, asked)) = found {
            let failed = !message["error"].is_null();
            let result = message["result"].take();
            let incomplete = failed || result["isIncomplete"] == true;
            let part = &mut round.parts[at];
            match &mut part.answer {
                // What it said before is better than nothing.
                Some(answer) if failed => answer.incomplete = true,
                answer => {
                    *answer = Some(Answer {
                        result,
                        asked,
                        incomplete,
                    });
                }
            }
            // Each server's answer is shown as it lands; a slow server never holds back a fast one.
            // One for an older text waits for the next request of Emacs.
            if self
                .docs
                .get(&round.path)
                .is_some_and(|d| d.version == round.version)
            {
                if incomplete && asked != round.end {
                    self.ask(&mut round, at, &json!({"triggerKind": 3}));
                }
                self.fill(&mut round);
                self.send_completion(&round);
            }
        }
        self.round = Some(round);
    }

    /// Set the candidates of `round` to what the answers have for its prefix.
    fn fill(&self, round: &mut Round) {
        let doc = &self.docs[&round.path];
        let before = doc
            .text
            .slice(doc.char_idx((round.end.0, 0))..doc.char_idx(round.end))
            .to_string();
        let cursor = doc.char_idx(round.end);
        round.candidates.clear();
        for part in &round.parts {
            let Some(answer) = &part.answer else {
                continue;
            };
            let utf8 = self.servers[part.server].utf8;
            let at = |line: u32, character: u32| doc.from_lsp(line, character, utf8);
            let line = |p: &Value| p["line"].as_u64().unwrap_or(0).fit();
            let character = |p: &Value| p["character"].as_u64().unwrap_or(0).fit();
            // The answer describes the text as it was: what was after the
            // cursor then has moved by what was typed since.
            let (asked, now) = (doc.to_lsp(answer.asked, utf8), doc.to_lsp(round.end, utf8));
            let (candidates, _) = completion::convert(
                &answer.result,
                &round.prefix,
                &before,
                part.server,
                (round.start, round.end),
                &part.commit,
                |p| at(line(p), character(p)),
                |p| {
                    let (line, character) = (line(p), character(p));
                    let moved = line == asked.0 && character >= asked.1;
                    at(line, character + if moved { now.1 - asked.1 } else { 0 })
                },
            );
            round.candidates.extend(candidates.into_iter().map(|mut c| {
                let reach = c.item.to.map(|to| doc.char_idx(to).saturating_sub(cursor));
                if c.item.whole {
                    c.item.tail = reach;
                } else {
                    c.item.after = reach;
                }
                c
            }));
        }
    }

    fn send_completion(&self, round: &Round) {
        let (items, truncated) = completion::finish(round.candidates.iter().collect());
        self.send(ToEmacs::Completion {
            id: round.id,
            path: round.path.clone(),
            version: round.version,
            start: round.start,
            items,
            incomplete: truncated
                || round.is_waiting()
                || round
                    .parts
                    .iter()
                    .any(|s| s.answer.as_ref().is_some_and(|a| a.incomplete)),
        });
    }

    pub(super) fn resolve_completion(&mut self, id: u64, path: String, label: String) {
        let candidate = self
            .round
            .as_ref()
            .filter(|r| r.path == path)
            .and_then(|r| {
                r.candidates
                    .iter()
                    .filter(|c| c.item.label == label)
                    .min_by(|a, b| a.sort.cmp(&b.sort))
            });
        let Some(candidate) = candidate else {
            return self.fail(id, "no such completion candidate");
        };
        let (server, item) = (candidate.server, candidate.raw.clone());
        let resolves = self.servers[server]
            .caps
            .provides(feature(crate::caps::COMPLETION), "", "")
            .is_some_and(|(_, o)| o["resolveProvider"] == true);
        let params = if resolves && self.servers[server].state == crate::server::State::Ready {
            vec![item.clone()]
        } else {
            vec![]
        };
        let request = Request::CompletionItemResolve {
            label,
            server,
            item,
        };
        self.send_to(server, id, request, path, params);
        self.finish_if_answered(id); // with what is known, if nobody was asked
    }
}
