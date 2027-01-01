//! Opening, changing, saving and closing documents, and telling servers.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;
use url::Url;

use super::Session;
use crate::config::find_root;
use crate::document::Document;
use crate::server::{Server, State};
use crate::wire::{Pos, ToEmacs};

impl Session {
    pub(super) fn open(&mut self, path: String, text: String, pins: crate::config::Pins) {
        self.close(&path);
        let file = Path::new(&path);
        let (Some(lang), Ok(uri)) = (
            self.config.language_for(file).cloned(),
            Url::from_file_path(file),
        ) else {
            self.send(ToEmacs::Buffer {
                path,
                servers: vec![],
                features: vec![],
                triggers: vec![],
                signature_triggers: vec![],
                on_type_triggers: vec![],
                commands: vec![],
            });
            return;
        };
        let mut servers = vec![];
        let mut filters = HashMap::new();
        let mut unavailable: Vec<(String, String)> = vec![];
        for server_ref in &lang.servers {
            let name = &server_ref.name.clone();
            let Some(config) = self.config.servers.get(name).cloned() else {
                unavailable.push((name.clone(), "not defined in the configuration".to_string()));
                continue;
            };
            // Each server has its own idea of where the project starts.
            let (root, why) = match find_root(name, &config, file, &pins) {
                Ok(found) => found,
                Err(reason) => {
                    unavailable.push((name.clone(), reason));
                    continue;
                }
            };
            let id = self
                .servers
                .iter()
                .position(|s| &s.name == name && s.root == root)
                .unwrap_or(self.servers.len());
            filters.insert(id, server_ref.clone());
            if id == self.servers.len() || self.servers[id].state == State::Exited {
                match Server::spawn(id, name, root, config, self.events.clone()) {
                    Ok(server) if id == self.servers.len() => self.servers.push(server),
                    Ok(server) => self.servers[id] = server,
                    Err(e) => {
                        unavailable.push((name.clone(), format!("{e:#}")));
                        continue;
                    }
                }
            }
            self.servers[id].root_why = why;
            // Settings files from the repository down to this root.
            let root = self.servers[id].root.clone();
            let top = crate::config::repository(&root).unwrap_or(&root);
            let dirs: Vec<std::path::PathBuf> = root
                .ancestors()
                .take_while(|d| d.starts_with(top))
                .filter(|d| self.watched.insert(d.join(".vscode")))
                .map(Path::to_path_buf)
                .collect();
            if !dirs.is_empty() {
                crate::watch::watch_settings(dirs, self.events.clone());
            }
            servers.push(id);
        }
        let doc = Document {
            path: path.clone(),
            uri,
            language: lang.name,
            version: 0,
            text: ropey::Rope::from_str(&text),
            servers,
            filters,
            unavailable,
            opened_on: HashSet::default(),
            diagnostics: HashMap::new(),
            raw_diagnostics: HashMap::new(),
            pulling: HashMap::new(),
            sent_diagnostics: HashMap::new(),
            sent_at: None,
            parts: std::collections::VecDeque::new(),
            // What Emacs shows from before this was opened is not known.
            moved: Some(0),
            view: 0,
            edited_at: None,
            hold: Duration::ZERO,
            tokens: None,
            lenses: None,
        };
        // Say it once per server, not on every file; the report keeps the reason.
        for (name, reason) in &doc.unavailable {
            if self.reported.insert(name.clone()) {
                self.message(1, format!("{name} is not available: {reason}"));
            }
        }
        let ready: Vec<usize> = doc
            .servers
            .iter()
            .copied()
            .filter(|id| self.servers[*id].state == State::Ready)
            .collect();
        self.docs.insert(path.clone(), doc);
        for id in ready {
            self.did_open(id, &path);
        }
        self.push_buffer(&path);
    }

    pub(super) fn did_open(&mut self, server: usize, path: &str) {
        let Some(doc) = self.docs.get_mut(path) else {
            return;
        };
        self.servers[server].notify(
            "textDocument/didOpen",
            json!({"textDocument": {"uri": doc.uri.as_str(), "languageId": doc.language, "version": doc.version, "text": doc.text.to_string()}}),
        );
        doc.opened_on.insert(server);
        let uri = doc.uri.to_string();
        self.schedule_pull(path);
        if let Some(items) = self.unopened_diagnostics.remove(&(server, uri.clone())) {
            self.diagnostics(server, &json!({"uri": uri, "diagnostics": items}));
        }
    }

    pub(super) fn change(&mut self, path: &str, version: i32, start: Pos, end: Pos, text: &str) {
        let Some(doc) = self.docs.get_mut(path) else {
            return;
        };
        // Ranges must be converted against the text as it was before the edit.
        let ranges: Vec<(usize, Pos, Pos)> = doc
            .opened_on
            .iter()
            .map(|id| {
                (
                    *id,
                    doc.to_lsp(start, self.servers[*id].utf8),
                    doc.to_lsp(end, self.servers[*id].utf8),
                )
            })
            .collect();
        doc.apply(start, end, text);
        doc.version = version;
        // Nobody sees them while this goes on: Emacs is not woken to read them.
        let now = Instant::now();
        doc.edited_at = Some(now);
        doc.view = start.0;
        // Parts planned before would be cut by lines that are others now.
        if start.0 != end.0 || text.contains('\n') {
            doc.moved_from(start.0);
        }
        if let Some(at) = self.diagnostics_due.get_mut(path) {
            *at = (*at).max(now + doc.hold);
        }
        if let Some(completion) = &mut self.completion {
            completion.edited(path, start, end, text);
        }
        for (id, request) in doc.pulling.drain() {
            self.servers[id].cancel(request); // its answer would describe old text
        }
        for (id, s, e) in ranges {
            let server = &self.servers[id];
            let change = match server.caps.sync_kind(&doc.language, path) {
                2 => {
                    json!({"range": {"start": {"line": s.0, "character": s.1}, "end": {"line": e.0, "character": e.1}}, "text": text})
                }
                1 => json!({"text": doc.text.to_string()}),
                _ => continue,
            };
            server.notify("textDocument/didChange", json!({"textDocument": {"uri": doc.uri.as_str(), "version": version}, "contentChanges": [change]}));
        }
        self.schedule_pull(path);
        self.cancel_requests_for_edit(path);
    }

    pub(super) fn close(&mut self, path: &str) {
        let Some(mut doc) = self.docs.remove(path) else {
            return;
        };
        for ((id, pulled), items) in doc.raw_diagnostics.drain() {
            if !pulled && !items.is_empty() {
                self.unopened_diagnostics
                    .insert((id, doc.uri.to_string()), Value::Array(items));
            }
        }
        for id in &doc.opened_on {
            self.servers[*id].notify(
                "textDocument/didClose",
                json!({"textDocument": {"uri": doc.uri.as_str()}}),
            );
        }
        if self.completion.as_ref().is_some_and(|r| r.path == path) {
            self.end_completion();
        }
        self.cancel_requests_of(path);
        self.diagnostics_due.remove(path);
        self.pulls.remove(path);
    }

    pub(super) fn save(&mut self, path: &str) {
        let Some(doc) = self.docs.get(path) else {
            return;
        };
        for id in &doc.opened_on {
            if let Some(text) = self.servers[*id].caps.did_save(&doc.language, path) {
                let mut params = json!({"textDocument": {"uri": doc.uri.as_str()}});
                if text {
                    params["text"] = json!(doc.text.to_string());
                }
                self.servers[*id].notify("textDocument/didSave", params);
            }
        }
        self.schedule_pull(path);
    }

    /// workspace/didRenameFiles, to every server that wants to know.
    pub(super) fn did_rename(&self, from: &str, to: &str) {
        let Some(params) = renamed(from, to) else {
            return;
        };
        let folder = Path::new(to).is_dir();
        for server in self.servers.iter().filter(|s| s.state == State::Ready) {
            let wanted = server
                .caps
                .options_of(
                    "/workspace/fileOperations/didRename",
                    "workspace/didRenameFiles",
                )
                .any(|options| crate::caps::operation_matches(options, from, folder));
            if wanted {
                server.notify("workspace/didRenameFiles", params.clone());
            }
        }
    }
}

/// `RenameFilesParams` for one file.
pub(super) fn renamed(from: &str, to: &str) -> Option<Value> {
    let uri = |path| Url::from_file_path(path).ok().map(String::from);
    Some(json!({"files": [{"oldUri": uri(from)?, "newUri": uri(to)?}]}))
}
