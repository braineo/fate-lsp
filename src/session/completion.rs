//! textDocument/completion and completionItem/resolve.

use serde_json::{Value, json};

use super::Session;
use super::language_features::Request;
use crate::caps::{COMPLETION, feature};
use crate::completion::{self, Candidate};
use crate::results::Fit;
use crate::server::Pending;
use crate::wire::{Pos, ToEmacs};

/// Completion of one word. What servers answered for its first characters is
/// kept and filtered again as more are typed; they are not asked again, and
/// a request still in flight is left to finish. A slow server would
/// otherwise never get to answer someone who types.
pub(super) struct Completion {
    /// The request of Emacs to answer, the latest for this word.
    id: u64,
    pub(super) path: String,
    version: i32,
    start: Pos,
    /// Where the cursor is.
    end: Pos,
    prefix: String,
    pub(super) providers: Vec<Provider>,
    /// What matches `prefix`; resolve looks candidates up here.
    candidates: Vec<Candidate>,
    /// Whether nothing but this word was edited since the servers were asked.
    current: bool,
}

/// A completion provider, and what it has to say so far.
pub(super) struct Provider {
    pub(super) server: usize,
    /// Its commit characters for all its items.
    commit: Value,
    /// The request in flight, and where the cursor was when it was sent.
    waiting: Option<(i64, Pos)>,
    list: Option<CompletionList>,
}

struct CompletionList {
    result: Value,
    /// Where the cursor was when it was asked for.
    asked: Pos,
    /// More typing can bring candidates that are not in it.
    incomplete: bool,
}

impl Completion {
    /// Follow an edit: `end` moves with what is typed into the word after the
    /// place servers were asked about, and any other edit outdates the completion.
    pub(super) fn edited(&mut self, path: &str, start: Pos, end: Pos, text: &str) {
        let asked = self
            .providers
            .iter()
            .flat_map(|s| [s.waiting.map(|w| w.1), s.list.as_ref().map(|l| l.asked)])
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
        self.providers.iter().any(|s| s.waiting.is_some())
    }
}

impl Session {
    pub(super) fn complete(&mut self, path: String, version: i32, pos: Pos, id: u64) {
        let Some(doc) = self.docs.get(&path).filter(|d| d.version == version) else {
            return self.end_completion();
        };
        let (start, prefix) = doc.prefix(pos);
        let same_word =
            |r: &Completion| r.current && r.path == path && r.start == start && r.end == pos;
        let mut kept = None;
        if self.completion.as_ref().is_some_and(same_word)
            && let Some(mut completion) = self.completion.take()
        {
            completion.prefix.clone_from(&prefix);
            self.filter(&mut completion);
            // With every answer in and nothing left that matches, ask again.
            if completion.is_waiting() || !completion.candidates.is_empty() {
                kept = Some(completion);
            }
        }
        self.end_completion();
        let mut completion = kept.unwrap_or_else(|| Completion {
            id,
            path: path.clone(),
            version,
            start,
            end: pos,
            prefix,
            providers: vec![],
            candidates: vec![],
            current: true,
        });
        (completion.id, completion.version) = (id, version);

        let doc = &self.docs[&path];
        let before = doc
            .char_idx(pos)
            .checked_sub(1)
            .map(|i| doc.text.char(i).to_string());
        let providers = self.providers(doc, COMPLETION);
        completion
            .providers
            .retain(|s| providers.iter().any(|(server, ..)| *server == s.server));
        for (server, _, options) in providers {
            let known = completion.providers.iter().position(|s| s.server == server);
            let context = if let Some(at) = known {
                let provider = &completion.providers[at];
                if provider.waiting.is_some()
                    || provider.list.as_ref().is_some_and(|l| !l.incomplete)
                {
                    continue;
                }
                json!({"triggerKind": 3})
            } else if !completion.prefix.is_empty() {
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
                completion.providers.push(Provider {
                    server,
                    commit: options["allCommitCharacters"].clone(),
                    waiting: None,
                    list: None,
                });
                completion.providers.len() - 1
            });
            self.ask(&mut completion, at, &context);
        }
        // A list that is being asked for again is not sent twice: Emacs
        // narrows the one it has until the answer comes.
        if !completion.is_waiting()
            || completion
                .providers
                .iter()
                .any(|s| s.waiting.is_none() && s.list.is_some())
        {
            self.send_completion(&completion);
        }
        self.completion = Some(completion);
    }

    /// Forget the current completion and stop the servers still working on it.
    pub(super) fn end_completion(&mut self) {
        for provider in self.completion.take().into_iter().flat_map(|r| r.providers) {
            if let Some((request, _)) = provider.waiting {
                self.servers[provider.server].cancel(request);
            }
        }
    }

    /// Ask the provider at index `at` for candidates at the cursor.
    fn ask(&mut self, completion: &mut Completion, at: usize, context: &Value) {
        let provider = &mut completion.providers[at];
        let doc = &self.docs[&completion.path];
        let (line, character) = doc.to_lsp(completion.end, self.servers[provider.server].utf8);
        let params = json!({"textDocument": {"uri": doc.uri.as_str()}, "position": {"line": line, "character": character}, "context": context});
        let request = self.servers[provider.server].request(
            "textDocument/completion",
            params,
            Pending::Completion,
        );
        provider.waiting = Some((request, completion.end));
    }

    pub(super) fn completion_response(&mut self, server: usize, request: i64, message: &mut Value) {
        let Some(mut completion) = self.completion.take() else {
            return;
        };
        let found = completion
            .providers
            .iter_mut()
            .enumerate()
            .find_map(|(at, s)| {
                let (_, asked) = s
                    .waiting
                    .take_if(|w| s.server == server && w.0 == request)?;
                Some((at, asked))
            });
        if let Some((at, asked)) = found {
            let failed = !message["error"].is_null();
            let result = message["result"].take();
            let incomplete = failed || result["isIncomplete"] == true;
            let provider = &mut completion.providers[at];
            match &mut provider.list {
                // What it said before is better than nothing.
                Some(list) if failed => list.incomplete = true,
                list => {
                    *list = Some(CompletionList {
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
                .get(&completion.path)
                .is_some_and(|d| d.version == completion.version)
            {
                if incomplete && asked != completion.end {
                    self.ask(&mut completion, at, &json!({"triggerKind": 3}));
                }
                self.filter(&mut completion);
                self.send_completion(&completion);
            }
        }
        self.completion = Some(completion);
    }

    /// Set the candidates of `completion` to what the lists have for its prefix.
    fn filter(&self, completion: &mut Completion) {
        let doc = &self.docs[&completion.path];
        let before = doc
            .text
            .slice(doc.char_idx((completion.end.0, 0))..doc.char_idx(completion.end))
            .to_string();
        let cursor = doc.char_idx(completion.end);
        completion.candidates.clear();
        for provider in &completion.providers {
            let Some(list) = &provider.list else {
                continue;
            };
            let utf8 = self.servers[provider.server].utf8;
            let at = |line: u32, character: u32| doc.from_lsp(line, character, utf8);
            let line = |p: &Value| p["line"].as_u64().unwrap_or(0).fit();
            let character = |p: &Value| p["character"].as_u64().unwrap_or(0).fit();
            // The list describes the text as it was: what was after the
            // cursor then has moved by what was typed since.
            let (asked, now) = (
                doc.to_lsp(list.asked, utf8),
                doc.to_lsp(completion.end, utf8),
            );
            let (candidates, _) = completion::convert(
                &list.result,
                &completion.prefix,
                &before,
                provider.server,
                (completion.start, completion.end),
                &provider.commit,
                |p| at(line(p), character(p)),
                |p| {
                    let (line, character) = (line(p), character(p));
                    let moved = line == asked.0 && character >= asked.1;
                    at(line, character + if moved { now.1 - asked.1 } else { 0 })
                },
            );
            completion
                .candidates
                .extend(candidates.into_iter().map(|mut c| {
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

    fn send_completion(&self, completion: &Completion) {
        let (items, truncated) = completion::finish(completion.candidates.iter().collect());
        self.send(ToEmacs::Completion {
            id: completion.id,
            path: completion.path.clone(),
            version: completion.version,
            start: completion.start,
            items,
            incomplete: truncated
                || completion.is_waiting()
                || completion
                    .providers
                    .iter()
                    .any(|s| s.list.as_ref().is_some_and(|l| l.incomplete)),
        });
    }

    pub(super) fn resolve_completion(&mut self, id: u64, path: String, label: String) {
        let candidate = self
            .completion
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
