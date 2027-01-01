//! textDocument/publishDiagnostics, and textDocument/diagnostic for
//! servers that must be asked.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

use super::Session;
use crate::caps::{DIAGNOSTICS, PULL_DIAGNOSTICS};
use crate::document::Document;
use crate::results::Fit;
use crate::server::Pending;
use crate::wire::{Diag, ToEmacs};

/// How long noisy server output is collected before one update reaches Emacs.
const DIAGNOSTICS_DELAY: Duration = Duration::from_millis(150);

/// Between two messages about the diagnostics of one file.
const DIAGNOSTICS_INTERVAL: Duration = Duration::from_millis(500);

/// Between two parts of them, when they are too many for one message.
const DIAGNOSTICS_PART_INTERVAL: Duration = Duration::from_millis(100);

/// Quiet time after the last edit before servers are asked for diagnostics.
const PULL_DELAY: Duration = Duration::from_millis(200);

impl Session {
    pub(super) fn diagnostics(&mut self, server: usize, params: &Value) {
        let utf8 = self.servers[server].utf8;
        let Some(uri) = params["uri"].as_str() else {
            return;
        };
        let Some(doc) = self.docs.values_mut().find(|d| d.uri.as_str() == uri) else {
            let key = (server, uri.to_string());
            if params["diagnostics"]
                .as_array()
                .is_some_and(|d| !d.is_empty())
            {
                self.unopened_diagnostics
                    .insert(key, params["diagnostics"].clone());
            } else {
                self.unopened_diagnostics.remove(&key);
            }
            return;
        };
        if !doc.allows(server, DIAGNOSTICS) {
            return;
        }
        if params["version"]
            .as_i64()
            .is_some_and(|v| v != i64::from(doc.version))
        {
            return; // computed for text the user has already changed
        }
        let items = convert_diagnostics(doc, utf8, &params["diagnostics"]);
        doc.diagnostics.insert((server, false), items);
        doc.raw_diagnostics.insert(
            (server, false),
            params["diagnostics"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        );
        let path = doc.path.clone();
        self.schedule_diagnostics(&path);
    }

    /// (Re)start the quiet-time countdown before pulling diagnostics for `path`.
    pub(super) fn schedule_pull(&mut self, path: &str) {
        self.pulls
            .insert(path.to_string(), Instant::now() + PULL_DELAY);
    }

    /// Ask every server that only hands out diagnostics on request.
    pub(super) fn pull(&mut self, path: &str) {
        let Some(doc) = self.docs.get(path) else {
            return;
        };
        let targets = self.providers(doc, PULL_DIAGNOSTICS);
        let (uri, version) = (doc.uri.to_string(), doc.version);
        for (id, _, options) in targets {
            let mut params = json!({"textDocument": {"uri": uri}});
            if let Some(identifier) = options["identifier"].as_str() {
                params["identifier"] = json!(identifier);
            }
            let request = self.servers[id].request(
                "textDocument/diagnostic",
                params,
                Pending::Diagnostics {
                    path: path.to_string(),
                    version,
                },
            );
            let doc = self.docs.get_mut(path).expect("checked above");
            if let Some(old) = doc.pulling.insert(id, request) {
                self.servers[id].cancel(old);
            }
        }
    }

    pub(super) fn pull_response(
        &mut self,
        server: usize,
        request: i64,
        path: &str,
        version: i32,
        message: &Value,
    ) {
        let utf8 = self.servers[server].utf8;
        let Some(doc) = self.docs.get_mut(path) else {
            return;
        };
        if doc.pulling.get(&server) == Some(&request) {
            doc.pulling.remove(&server);
        }
        if doc.version != version {
            return; // a pull for the newer text is already scheduled
        }
        let error = &message["error"];
        if error["code"] == -32802 {
            self.schedule_pull(path); // ServerCancelled: the server wants a retry
        } else if !error.is_null() {
            self.servers[server].log(format!("textDocument/diagnostic failed: {error}"));
        } else if message["result"]["kind"] != "unchanged" {
            let items = convert_diagnostics(doc, utf8, &message["result"]["items"]);
            doc.diagnostics.insert((server, true), items);
            doc.raw_diagnostics.insert(
                (server, true),
                message["result"]["items"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default(),
            );
            self.schedule_diagnostics(path);
        }
    }

    pub(super) fn schedule_diagnostics(&mut self, path: &str) {
        let Some(doc) = self.docs.get(path) else {
            return;
        };
        let at = [
            Some(Instant::now() + DIAGNOSTICS_DELAY),
            doc.edited_at.map(|at| at + doc.hold),
            doc.sent_at.map(|at| at + DIAGNOSTICS_INTERVAL),
        ];
        let at = at.into_iter().flatten().max().expect("the first is there");
        self.diagnostics_due.entry(path.to_string()).or_insert(at);
    }

    /// Tell Emacs the diagnostics of the servers that have others than it knows.
    pub(super) fn send_diagnostics(&mut self, path: &str, now: Instant) {
        let Some(doc) = self.docs.get_mut(path) else {
            return;
        };
        let Some((lines, changed)) = doc.next_part(now) else {
            return;
        };
        let message = ToEmacs::Diagnostics {
            path: path.to_string(),
            version: doc.version,
            lines: (lines != (0, u32::MAX)).then_some(lines),
            changed: changed
                .into_iter()
                .map(|(id, items)| (self.servers[id].name.clone(), items))
                .collect(),
        };
        // The rest of the round, or what came while it was sent.
        let next = now + DIAGNOSTICS_PART_INTERVAL;
        if !doc.parts.is_empty() {
            self.diagnostics_due.insert(path.to_string(), next);
        } else if !doc.told() {
            let round = doc.sent_at.map_or(next, |at| at + DIAGNOSTICS_INTERVAL);
            self.diagnostics_due
                .insert(path.to_string(), next.max(round));
        }
        self.send(message);
    }
}

fn convert_diagnostics(doc: &Document, utf8: bool, items: &Value) -> Vec<Diag> {
    let position = |p: &Value| {
        doc.from_lsp(
            p["line"].as_u64().unwrap_or(0).fit(),
            p["character"].as_u64().unwrap_or(0).fit(),
            utf8,
        )
    };
    items
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| Diag {
            start: position(&d["range"]["start"]),
            end: position(&d["range"]["end"]),
            sev: d["severity"].as_u64().unwrap_or(1).fit(),
            msg: d["message"].as_str().unwrap_or_default().to_string(),
            src: d["source"].as_str().map(String::from),
            tags: d["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_u64().map(Fit::fit))
                .collect(),
        })
        .collect()
}
