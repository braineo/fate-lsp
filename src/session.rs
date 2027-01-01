//! The session actor. It owns every piece of state and handles one event at a
//! time, so there are no locks and no ordering surprises. Servers and Emacs
//! only ever talk to it through `Event`.

use crate::digest::{Fit, Response};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::time::Instant;
use url::Url;

use crate::caps::{COMPLETION, DIAGNOSTICS, FEATURES, PULL_DIAGNOSTICS, Source, feature};
use crate::completion::{self, Candidate};
use crate::config::{Config, find_root};
use crate::document::Document;
use crate::server::{Pending, Server, State};
use crate::wire::{Diag, FromEmacs, Pos, ServerInfo, ToEmacs};

mod language_features;
mod requests;
pub use language_features::retried_methods;

pub enum Event {
    Emacs(FromEmacs),
    EmacsClosed,
    Server(usize, Value),
    ServerLog(usize, String),
    ServerExit(usize),
    /// Files changed on disk: (path, 1 created / 2 changed / 3 deleted).
    Files(Vec<(std::path::PathBuf, u8)>),
}

/// How long noisy server output is collected before one update reaches Emacs.
const DIAGNOSTICS_DELAY: Duration = Duration::from_millis(150);
/// Between two messages about the diagnostics of one file.
const DIAGNOSTICS_INTERVAL: Duration = Duration::from_millis(500);
/// Between two parts of them, when they are too many for one message.
const DIAGNOSTICS_PART_INTERVAL: Duration = Duration::from_millis(100);
const MESSAGE_DELAY: Duration = Duration::from_millis(250);
const PROGRESS_DELAY: Duration = Duration::from_millis(500);
/// Quiet time after the last edit before servers are asked for diagnostics.
const PULL_DELAY: Duration = Duration::from_millis(200);
/// File changes are collected this long, so a branch switch is one notification.
const FILES_DELAY: Duration = Duration::from_millis(200);
/// VS Code's rule: give up on a server that crashes 5 times within 3 minutes.
const MAX_CRASHES: usize = 4;
const CRASH_WINDOW: Duration = Duration::from_secs(180);
/// How long servers get to answer `shutdown` before they are killed.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// Completion of one word. What servers answered for its first characters is
/// kept and filtered again as more are typed; they are not asked again, and
/// a request still in flight is left to finish. A slow server would
/// otherwise never get to answer someone who types.
struct Round {
    /// The request of Emacs to answer, the latest for this word.
    id: u64,
    path: String,
    version: i32,
    start: Pos,
    /// Where the cursor is.
    end: Pos,
    prefix: String,
    parts: Vec<Part>,
    /// What matches `prefix`; resolve looks candidates up here.
    candidates: Vec<Candidate>,
    /// Whether nothing but this word was edited since the servers were asked.
    current: bool,
}

/// One server's part in a completion round.
struct Part {
    server: usize,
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
    fn edited(&mut self, path: &str, start: Pos, end: Pos, text: &str) {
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

pub struct Session {
    config: Config,
    events: UnboundedSender<Event>,
    out: UnboundedSender<String>,
    servers: Vec<Server>,
    docs: HashMap<String, Document>,
    round: Option<Round>,
    /// Servers whose failure to start has already been shown to the user.
    reported: std::collections::HashSet<String>,
    /// Coalescing outbox: one pending message per key, newest wins.
    outbox: HashMap<String, (Instant, ToEmacs)>,
    /// Files whose diagnostics changed, and when Emacs is told.
    diagnostics_due: HashMap<String, Instant>,
    /// What each server at work is doing, and what Emacs knows of it.
    progress: BTreeMap<usize, String>,
    sent_progress: Vec<(String, String)>,
    /// Documents due a textDocument/diagnostic pull, and when.
    pulls: HashMap<String, Instant>,
    /// Pushed diagnostics of files that are not open, by server and URI. A
    /// server says them once (rust-analyzer: cargo's), so they are kept for
    /// when the file is opened.
    parked: HashMap<(usize, String), Value>,
    requests: Vec<requests::PendingRequest>,
    /// The code actions last listed for Emacs, by index.
    actions: Vec<(usize, Value)>,
    applies: requests::Applies,
    next_apply: u64,
    /// Questions Emacs has been asked: id -> (server, what the answer is for).
    asks: HashMap<u64, (usize, Question)>,
    /// Project roots with a watcher thread.
    watched: std::collections::HashSet<std::path::PathBuf>,
    /// File changes not yet reported to servers, and when they will be.
    file_changes: HashMap<std::path::PathBuf, u8>,
    files_due: Option<Instant>,
    settings: crate::settings::Files,
}

/// What becomes of the answer to a question.
enum Question {
    /// An adapter's: what each choice does.
    Adapter(Vec<Vec<crate::adapter::Effect>>),
    /// The server's own request: its id, and the actions to answer with.
    Server { request: Value, actions: Vec<Value> },
}

impl Session {
    pub fn new(
        config: Config,
        events: UnboundedSender<Event>,
        out: UnboundedSender<String>,
    ) -> Session {
        Session {
            config,
            events,
            out,
            servers: vec![],
            docs: HashMap::new(),
            round: None,
            reported: HashSet::default(),
            outbox: HashMap::new(),
            diagnostics_due: HashMap::new(),
            progress: BTreeMap::new(),
            sent_progress: vec![],
            pulls: HashMap::new(),
            parked: HashMap::new(),
            requests: vec![],
            actions: vec![],
            applies: HashMap::new(),
            next_apply: 0,
            asks: HashMap::new(),
            watched: HashSet::default(),
            file_changes: HashMap::new(),
            files_due: None,
            settings: crate::settings::Files::default(),
        }
    }

    pub async fn run(mut self, mut rx: UnboundedReceiver<Event>) {
        loop {
            let due = self
                .outbox
                .values()
                .map(|(at, _)| *at)
                .chain(self.pulls.values().copied())
                .chain(self.diagnostics_due.values().copied())
                .chain(self.files_due)
                .chain(self.retry_due())
                .min();
            tokio::select! {
                event = rx.recv() => match event {
                    None | Some(Event::EmacsClosed) => break,
                    Some(event) => self.handle(event),
                },
                () = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => self.flush(),
            }
        }
        self.shutdown(&mut rx).await;
    }

    /// Emacs is gone: let servers save their state, as the protocol asks.
    async fn shutdown(&mut self, rx: &mut UnboundedReceiver<Event>) {
        let mut waiting = 0;
        for server in self.servers.iter_mut().filter(|s| s.state == State::Ready) {
            server.request("shutdown", Value::Null, Pending::Shutdown);
            waiting += 1;
        }
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while waiting > 0 {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(Event::Server(id, message))) => {
                    let request = message["id"]
                        .as_i64()
                        .filter(|_| message["method"].is_null());
                    if let Some(Pending::Shutdown) =
                        request.and_then(|r| self.servers[id].pending.remove(&r))
                    {
                        self.servers[id].notify("exit", Value::Null);
                        waiting -= 1;
                    }
                }
                Ok(Some(Event::ServerExit(_))) => waiting -= 1,
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
        // Give the writers a moment to flush; whatever is left is killed on drop.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Emacs(FromEmacs::Open {
                path,
                text,
                pins,
                hold,
            }) => {
                self.open(path.clone(), text, pins);
                if let Some(doc) = self.docs.get_mut(&path) {
                    doc.hold = Duration::from_millis(hold);
                }
            }
            Event::Emacs(FromEmacs::View { path, line }) => {
                if let Some(doc) = self.docs.get_mut(&path) {
                    doc.view = line;
                }
            }
            Event::Emacs(FromEmacs::SettingsChanged) => self.settings_changed(),
            Event::Emacs(FromEmacs::Change {
                path,
                version,
                start,
                end,
                text,
            }) => self.change(&path, version, start, end, &text),
            Event::Emacs(FromEmacs::Close { path }) => self.close(&path),
            Event::Emacs(FromEmacs::Save { path }) => self.save(&path),
            Event::Emacs(FromEmacs::Complete {
                path,
                version,
                pos,
                id,
            }) => self.complete(path, version, pos, id),
            Event::Emacs(FromEmacs::Describe { path, formatter }) => {
                let text = self.describe(&path, formatter.as_deref());
                self.send(ToEmacs::Describe { path, text });
            }
            Event::Emacs(FromEmacs::Request {
                id,
                path,
                version,
                kind,
                start,
                end,
                args,
            }) => self.request(id, path, version, &kind, start, end, args),
            Event::Emacs(FromEmacs::Applied { id, ok }) => self.applied(id, ok),
            Event::Emacs(FromEmacs::Answer { id, choice }) => {
                match self.asks.remove(&id) {
                    Some((server, Question::Adapter(mut choices))) => {
                        if let Some(chosen) = choice.filter(|c| *c < choices.len()) {
                            self.effects(server, choices.swap_remove(chosen));
                        }
                    }
                    Some((server, Question::Server { request, actions })) => {
                        // The action goes back whole, with whatever the server put in it.
                        let chosen = choice.and_then(|c| actions.into_iter().nth(c));
                        self.servers[server].respond(&request, Ok(chosen.unwrap_or_default()));
                    }
                    None => {}
                }
            }
            Event::Emacs(FromEmacs::Verify { path, text }) => match self.docs.get(&path) {
                Some(doc) if doc.text == text.as_str() => {
                    self.message(3, format!("in sync: {path}"));
                }
                Some(_) => self.message(1, format!("OUT OF SYNC: {path}")),
                None => self.message(2, format!("not managed: {path}")),
            },
            Event::Server(id, message) => self.server_message(id, message),
            Event::ServerLog(id, line) => self.servers[id].log(line),
            Event::ServerExit(id) => self.server_exit(id),
            Event::Files(changes) => {
                if changes
                    .iter()
                    .any(|(path, _)| path.ends_with(crate::settings::VSCODE_FILE))
                {
                    self.settings_changed();
                }
                for (path, change) in changes {
                    // Created then changed is still news of a creation.
                    let known = self.file_changes.get(&path).copied();
                    self.file_changes.insert(
                        path,
                        if known == Some(crate::watch::CREATED) && change == crate::watch::CHANGED {
                            known.unwrap()
                        } else {
                            change
                        },
                    );
                }
                self.files_due.get_or_insert(Instant::now() + FILES_DELAY);
            }
            Event::EmacsClosed => {}
        }
    }

    // ---- output to Emacs

    fn send(&self, message: ToEmacs) {
        let _ = self
            .out
            .send(serde_json::to_string(&message).expect("serializable"));
    }

    /// Queue `message` under `key`. A newer message for the same key replaces
    /// it without pushing the deadline back, so Emacs sees at most one update
    /// per `delay` and never waits longer than `delay`.
    fn schedule(&mut self, key: String, delay: Duration, message: ToEmacs) {
        let at = self
            .outbox
            .get(&key)
            .map_or_else(|| Instant::now() + delay, |(at, _)| *at);
        self.outbox.insert(key, (at, message));
    }

    fn flush(&mut self) {
        let now = Instant::now();
        let due: Vec<String> = self
            .outbox
            .iter()
            .filter(|(_, (at, _))| *at <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for key in due {
            let (_, message) = self.outbox.remove(&key).expect("key just listed");
            if let ToEmacs::Progress { servers } = &message {
                if *servers == self.sent_progress {
                    continue;
                }
                self.sent_progress.clone_from(servers);
            }
            self.send(message);
        }
        let due: Vec<String> = self
            .diagnostics_due
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(path, _)| path.clone())
            .collect();
        for path in due {
            self.diagnostics_due.remove(&path);
            self.send_diagnostics(&path, now);
        }
        self.send_retries(now);
        if self.files_due.is_some_and(|at| at <= now) {
            self.files_due = None;
            let changes = std::mem::take(&mut self.file_changes);
            for server in self
                .servers
                .iter()
                .filter(|s| s.state == State::Ready && !s.interests.is_empty())
            {
                let wanted: Vec<Value> = changes
                    .iter()
                    .filter(|(path, change)| crate::watch::wanted(&server.interests, path, **change))
                    .filter_map(|(path, change)| Some(json!({"uri": Url::from_file_path(path).ok()?.as_str(), "type": change})))
                    .collect();
                if !wanted.is_empty() {
                    server.notify(
                        "workspace/didChangeWatchedFiles",
                        json!({"changes": wanted}),
                    );
                }
            }
        }
        let due: Vec<String> = self
            .pulls
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(path, _)| path.clone())
            .collect();
        for path in due {
            self.pulls.remove(&path);
            self.pull(&path);
        }
    }

    fn message(&self, level: u8, text: String) {
        self.send(ToEmacs::Message { level, text });
    }

    // ---- documents

    fn open(&mut self, path: String, text: String, pins: crate::config::Pins) {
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
                commands: vec![],
            });
            return;
        };
        let mut servers = vec![];
        let mut filters = HashMap::new();
        let mut unavailable: Vec<(String, String)> = vec![];
        for server_ref in &lang.servers {
            let name = &server_ref.name().to_string();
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

    fn did_open(&mut self, server: usize, path: &str) {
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
        if let Some(items) = self.parked.remove(&(server, uri.clone())) {
            self.diagnostics(server, &json!({"uri": uri, "diagnostics": items}));
        }
    }

    fn change(&mut self, path: &str, version: i32, start: Pos, end: Pos, text: &str) {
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
        if let Some(round) = &mut self.round {
            round.edited(path, start, end, text);
        }
        for (id, request) in doc.pulling.drain() {
            self.servers[id].cancel(request); // its answer would describe old text
        }
        for (id, s, e) in ranges {
            let server = &self.servers[id];
            let change = match server.caps.sync_kind() {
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

    fn close(&mut self, path: &str) {
        let Some(mut doc) = self.docs.remove(path) else {
            return;
        };
        for ((id, pulled), items) in doc.raw_diagnostics.drain() {
            if !pulled && !items.is_empty() {
                self.parked
                    .insert((id, doc.uri.to_string()), Value::Array(items));
            }
        }
        for id in &doc.opened_on {
            self.servers[*id].notify(
                "textDocument/didClose",
                json!({"textDocument": {"uri": doc.uri.as_str()}}),
            );
        }
        if self.round.as_ref().is_some_and(|r| r.path == path) {
            self.end_round();
        }
        self.cancel_requests_of(path);
        self.diagnostics_due.remove(path);
        self.pulls.remove(path);
    }

    fn save(&mut self, path: &str) {
        let Some(doc) = self.docs.get(path) else {
            return;
        };
        for id in &doc.opened_on {
            let save = &self.servers[*id].caps.fixed["textDocumentSync"]["save"];
            if !save.is_null() && save != &Value::Bool(false) {
                let mut params = json!({"textDocument": {"uri": doc.uri.as_str()}});
                if save["includeText"] == true {
                    params["text"] = json!(doc.text.to_string());
                }
                self.servers[*id].notify("textDocument/didSave", params);
            }
        }
        self.schedule_pull(path);
    }

    /// Servers that provide `feat` for this document right now, in priority order.
    fn providers(&self, doc: &Document, feat: &str) -> Vec<(usize, Source, Value)> {
        doc.servers
            .iter()
            .filter(|id| doc.opened_on.contains(id) && doc.allows(**id, feat))
            .filter_map(|id| {
                let (source, options) =
                    self.servers[*id]
                        .caps
                        .provides(feature(feat), &doc.language, &doc.path)?;
                Some((*id, source, options.clone()))
            })
            .collect()
    }

    fn push_buffer(&mut self, path: &str) {
        let Some(doc) = self.docs.get(path) else {
            return;
        };
        let servers = doc
            .servers
            .iter()
            .map(|id| ServerInfo {
                name: self.servers[*id].name.clone(),
                state: self.servers[*id].state.name(),
                root: self.servers[*id].root.display().to_string(),
            })
            .collect();
        let features = FEATURES
            .iter()
            .filter(|f| f.implemented && !self.providers(doc, f.name).is_empty())
            .map(|f| f.name)
            .collect();
        // Characters after which servers want to be asked, per feature.
        let characters = |feature: &str, keys: &[&str]| {
            let mut found: Vec<String> = self
                .providers(doc, feature)
                .iter()
                .flat_map(|(_, _, options)| {
                    keys.iter()
                        .filter_map(|key| options[*key].as_array())
                        .flatten()
                        .filter_map(|c| c.as_str().map(String::from))
                        .collect::<Vec<_>>()
                })
                .collect();
            found.sort();
            found.dedup();
            found
        };
        let triggers = characters(COMPLETION, &["triggerCharacters"]);
        let signature_triggers = characters(
            "signature-help",
            &["triggerCharacters", "retriggerCharacters"],
        );
        let commands = self.commands(doc);
        self.send(ToEmacs::Buffer {
            path: path.to_string(),
            servers,
            features,
            triggers,
            signature_triggers,
            commands,
        });
    }

    /// The commands the buffer's servers say they can execute, now.
    pub(crate) fn commands(&self, doc: &Document) -> Vec<crate::wire::CommandInfo> {
        let mut commands: Vec<crate::wire::CommandInfo> = vec![];
        for id in &doc.servers {
            let server = &self.servers[*id];
            if server.state != State::Ready {
                continue;
            }
            for c in server.adapter.commands() {
                if commands.iter().any(|known| known.id == c.id) {
                    continue;
                }
                commands.push(crate::wire::CommandInfo {
                    id: c.id.to_string(),
                    title: c.title.to_string(),
                    server: server.name.clone(),
                    needs: c.needs,
                });
            }
            let dynamic = server
                .caps
                .dynamic
                .iter()
                .filter(|(_, method, _)| method == "workspace/executeCommand")
                .map(|(_, _, options)| options);
            for options in
                std::iter::once(&server.caps.fixed["executeCommandProvider"]).chain(dynamic)
            {
                for command in options["commands"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if commands.iter().any(|c| c.id == command) || server.adapter.hides(command) {
                        continue; // the first server in the language's list keeps the id
                    }
                    let title = server
                        .config
                        .commands
                        .get(command)
                        .and_then(|c| c.title.clone())
                        .unwrap_or_else(|| command.to_string());
                    // ponytail: every command takes its arguments from the document;
                    // "position" and "range" arrive with the adapters.
                    commands.push(crate::wire::CommandInfo {
                        id: command.to_string(),
                        title,
                        server: server.name.clone(),
                        needs: "nothing",
                    });
                }
            }
        }
        commands
    }

    fn push_buffers_of(&mut self, server: usize) {
        let paths: Vec<String> = self
            .docs
            .values()
            .filter(|d| d.servers.contains(&server))
            .map(|d| d.path.clone())
            .collect();
        for path in paths {
            self.push_buffer(&path);
            self.schedule_pull(&path); // what the server offers may have changed
        }
    }

    // ---- completion

    fn complete(&mut self, path: String, version: i32, pos: Pos, id: u64) {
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
    fn end_round(&mut self) {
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

    fn completion_response(&mut self, server: usize, request: i64, message: &mut Value) {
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

    // ---- servers

    fn server_message(&mut self, id: usize, mut message: Value) {
        let method = message["method"].as_str();
        match (method, message.get("id")) {
            (Some(method), Some(request)) => {
                self.server_request(id, method, request, &message["params"]);
            }
            (Some(method), None) => self.server_notification(id, method, &message["params"]),
            (None, Some(response)) => {
                let Some(request) = response.as_i64() else {
                    return;
                };
                match self.servers[id].pending.remove(&request) {
                    Some(Pending::Initialize) => self.initialized(id, &message),
                    Some(Pending::Completion) => {
                        self.completion_response(id, request, &mut message);
                    }
                    Some(Pending::Diagnostics { path, version }) => {
                        self.pull_response(id, request, &path, version, &message);
                    }
                    Some(Pending::Request { id: asked }) => {
                        self.response(id, request, asked, &mut message);
                    }
                    // None: cancelled or unknown, the answer is no longer wanted.
                    Some(Pending::Shutdown) | None => {}
                }
            }
            (None, None) => {}
        }
    }

    fn initialized(&mut self, id: usize, response: &Value) {
        if !response["error"].is_null() {
            self.message(
                1,
                format!(
                    "{}: initialize failed: {}",
                    self.servers[id].name, response["error"]["message"]
                ),
            );
            // A server may stay alive after refusing: replacing it at the
            // next open is what ends the process.
            self.servers[id].state = State::Exited;
            let paths: Vec<String> = self
                .docs
                .values()
                .filter(|d| d.servers.contains(&id))
                .map(|d| d.path.clone())
                .collect();
            for path in paths {
                self.push_buffer(&path);
            }
            return;
        }
        let server = &mut self.servers[id];
        server.caps.fixed = response["result"]["capabilities"].clone();
        server.utf8 = server.caps.fixed["positionEncoding"] == "utf-8";
        server.state = State::Ready;
        server.notify("initialized", json!({}));
        // Sent even when empty: some servers (pyright) do not start analysing
        // until they have seen one, and every mainstream client sends it.
        let settings = self.resolved_settings(id, None);
        self.servers[id].notify(
            "workspace/didChangeConfiguration",
            json!({"settings": settings}),
        );
        let paths: Vec<String> = self
            .docs
            .values()
            .filter(|d| d.servers.contains(&id))
            .map(|d| d.path.clone())
            .collect();
        for path in paths {
            self.did_open(id, &path);
            self.push_buffer(&path);
        }
    }

    fn server_request(&mut self, id: usize, method: &str, request: &Value, params: &Value) {
        if method == "workspace/applyEdit" {
            return self.server_apply_edit(id, request, params);
        }
        if method == "window/showMessageRequest" {
            return self.server_question(id, request, params);
        }
        if method == "workspace/configuration" {
            // Each item is answered for the file it names: settings can differ
            // between the packages of one repository.
            let answers: Vec<Value> = params["items"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| {
                    let scope = crate::digest::path_of(&item["scopeUri"]);
                    let tree = self.resolved_settings(id, scope.as_deref());
                    let section = item["section"].as_str().unwrap_or("");
                    match crate::settings::section(&tree, section) {
                        // A whole namespace ("rust-analyzer") with nothing set is
                        // an empty object: servers take null to mean "no change"
                        // and would keep a setting that was just removed.
                        Value::Null if !section.contains('.') => json!({}),
                        found => found.clone(),
                    }
                })
                .collect();
            self.servers[id].respond(request, Ok(Value::Array(answers)));
            // The server has just read its settings: what it showed may be out
            // of date, and not every server says so.
            return self.schedule(
                "refresh:inlay-hint".into(),
                MESSAGE_DELAY,
                ToEmacs::Refresh { kind: "inlay-hint" },
            );
        }
        if let Some((result, effects)) = self.servers[id].adapter.request(method, params) {
            self.servers[id].respond(request, Ok(result));
            return self.effects(id, effects);
        }
        let server = &mut self.servers[id];
        let result = match method {
            "window/workDoneProgress/create"
            | "workspace/diagnostic/refresh"
            | "workspace/inlayHint/refresh"
            | "workspace/semanticTokens/refresh" => Ok(Value::Null),
            "client/registerCapability" => {
                server.caps.register(params);
                Ok(Value::Null)
            }
            "client/unregisterCapability" => {
                server.caps.unregister(params);
                Ok(Value::Null)
            }
            "workspace/workspaceFolders" => Ok(
                json!([{"uri": Url::from_file_path(&server.root).map_or_default(String::from), "name": server.name}]),
            ),
            _ => {
                server.unhandled.insert(format!("{method} (request)"));
                Err((-32601, "method not supported by fate-lsp"))
            }
        };
        server.respond(request, result);
        if method.starts_with("client/") {
            let server = &mut self.servers[id];
            let watchers = server
                .caps
                .dynamic
                .iter()
                .filter(|(_, method, _)| method == "workspace/didChangeWatchedFiles")
                .map(|(_, _, options)| options);
            server.interests = crate::watch::interests(watchers, &server.root);
            // The watcher starts with the first server that asks for one.
            if !server.interests.is_empty() && self.watched.insert(server.root.clone()) {
                crate::watch::watch(server.root.clone(), self.events.clone());
            }
        }
        if method.starts_with("client/") || method == "workspace/diagnostic/refresh" {
            self.push_buffers_of(id);
        }
        if method == "workspace/semanticTokens/refresh" {
            for doc in self.docs.values_mut() {
                doc.tokens = None;
            }
            // An answer on its way may be from before.
            self.cancel_semantic_tokens();
        }
        match method {
            // Emacs asks again for whatever it draws from servers' answers.
            "workspace/inlayHint/refresh" | "workspace/semanticTokens/refresh" => self.schedule(
                "refresh:inlay-hint".into(),
                MESSAGE_DELAY,
                ToEmacs::Refresh { kind: "inlay-hint" },
            ),
            _ => {}
        }
    }

    fn server_notification(&mut self, id: usize, method: &str, params: &Value) {
        match method {
            "textDocument/publishDiagnostics" => self.diagnostics(id, params),
            "$/progress" => {
                let value = &params["value"];
                let text = (value["kind"] != "end").then(|| {
                    let mut text = String::new();
                    for part in [value["title"].as_str(), value["message"].as_str()]
                        .into_iter()
                        .flatten()
                    {
                        text += part;
                        text.push(' ');
                    }
                    if let Some(percent) = value["percentage"].as_u64() {
                        let _ = write!(text, "{percent}%");
                    }
                    text.trim().to_string()
                });
                match text {
                    Some(text) => self.progress.insert(id, text),
                    None => self.progress.remove(&id),
                };
                self.schedule_progress();
            }
            "window/logMessage" => {
                let line = params["message"].as_str().unwrap_or_default().to_string();
                self.servers[id].log(line);
            }
            "window/showMessage" => {
                let text = format!(
                    "{}: {}",
                    self.servers[id].name,
                    params["message"].as_str().unwrap_or_default()
                );
                let level = params["type"].as_u64().unwrap_or(3).fit();
                self.schedule(
                    format!("message:{id}"),
                    MESSAGE_DELAY,
                    ToEmacs::Message { level, text },
                );
            }
            _ => match self.servers[id].adapter.notification(method, params) {
                Some(effects) => self.effects(id, effects),
                // The protocol lets a client ignore `$/` notifications.
                None if method.starts_with("$/") => {}
                None => drop(self.servers[id].unhandled.insert(method.to_string())),
            },
        }
    }

    fn diagnostics(&mut self, server: usize, params: &Value) {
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
                self.parked.insert(key, params["diagnostics"].clone());
            } else {
                self.parked.remove(&key);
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
    fn schedule_pull(&mut self, path: &str) {
        self.pulls
            .insert(path.to_string(), Instant::now() + PULL_DELAY);
    }

    /// Ask every server that only hands out diagnostics on request.
    fn pull(&mut self, path: &str) {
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

    fn pull_response(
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

    fn schedule_diagnostics(&mut self, path: &str) {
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
    fn send_diagnostics(&mut self, path: &str, now: Instant) {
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

    fn schedule_progress(&mut self) {
        let servers = self
            .progress
            .iter()
            .map(|(id, text)| (self.servers[*id].name.clone(), text.clone()))
            .collect();
        self.schedule(
            "progress".into(),
            PROGRESS_DELAY,
            ToEmacs::Progress { servers },
        );
    }

    fn server_exit(&mut self, id: usize) {
        if self.servers[id].state == State::Exited {
            return; // refused to initialize: already said
        }
        let was_ready = self.servers[id].state == State::Ready;
        self.servers[id].state = State::Exited;
        self.servers[id].pending.clear();
        // The next process did not ask what this one asked.
        self.asks
            .retain(|_, (server, q)| *server != id || matches!(q, Question::Adapter(_)));
        if let Some(round) = &mut self.round {
            round.parts.retain(|s| s.server != id);
        }
        let paths: Vec<String> = self
            .docs
            .values()
            .filter(|d| d.servers.contains(&id))
            .map(|d| d.path.clone())
            .collect();
        for path in &paths {
            let doc = self.docs.get_mut(path).expect("listed above");
            doc.opened_on.remove(&id);
            for pulled in [false, true] {
                doc.diagnostics.remove(&(id, pulled));
                doc.raw_diagnostics.remove(&(id, pulled));
            }
            doc.pulling.remove(&id);
            doc.tokens = None;
            self.schedule_diagnostics(path);
        }
        self.parked.retain(|(server, _), _| *server != id);
        self.requests_lost_server(id);
        self.actions.retain(|(server, _)| *server != id);
        if self.progress.remove(&id).is_some() {
            self.schedule_progress();
        }
        let (name, root, config, restarts, mut crashes) = {
            let s = &mut self.servers[id];
            (
                s.name.clone(),
                s.root.clone(),
                s.config.clone(),
                s.restarts,
                std::mem::take(&mut s.crashes),
            )
        };
        crashes.push(std::time::Instant::now());
        crashes.retain(|at| at.elapsed() < CRASH_WINDOW);
        // A server that died during startup would only die again.
        if was_ready && crashes.len() <= MAX_CRASHES && !paths.is_empty() {
            match Server::spawn(id, &name, root, config, self.events.clone()) {
                Ok(mut server) => {
                    server.restarts = restarts + 1;
                    server.crashes = crashes;
                    server.log.extend(std::mem::take(&mut self.servers[id].log));
                    self.servers[id] = server;
                    self.message(2, format!("{name} exited; restarting"));
                }
                Err(e) => self.message(1, format!("{e:#}")),
            }
        } else if was_ready && !paths.is_empty() {
            self.message(1, format!("{name} crashed {} times in 3 minutes and will not be restarted; see M-x fate-lsp-describe", crashes.len()));
        } else {
            self.message(
                1,
                format!("{name} exited; see M-x fate-lsp-describe for its log"),
            );
        }
        for path in &paths {
            self.push_buffer(path);
        }
    }

    // ---- settings

    /// The settings layers for `server` and the file `scope` (or its project
    /// root when there is none), in merge order.
    fn settings_layers(
        &mut self,
        server: usize,
        scope: Option<&str>,
    ) -> Vec<crate::settings::Layer> {
        let s = &self.servers[server];
        let mut errors = vec![];
        let mut layers = vec![crate::settings::Layer {
            name: format!("server definition of {}", s.name),
            tree: s.config.settings.clone(),
        }];
        layers.extend(
            self.settings
                .layers(&s.root, scope.map(Path::new), &mut errors),
        );
        for error in errors {
            if self.reported.insert(error.clone()) {
                self.message(1, format!("settings ignored: {error}"));
            }
        }
        layers
    }

    /// Everything that is set for `scope`, editor-only keys included.
    fn settings_tree(&mut self, server: usize, scope: Option<&str>) -> Value {
        let mut tree = json!({});
        // A layer without settings is null, which must not erase the others.
        for layer in self
            .settings_layers(server, scope)
            .iter()
            .filter(|l| !l.tree.is_null())
        {
            crate::settings::merge(&mut tree, &layer.tree);
        }
        tree
    }

    /// What `server` is sent for `scope`.
    fn resolved_settings(&mut self, server: usize, scope: Option<&str>) -> Value {
        let mut tree = crate::settings::for_server(self.settings_tree(server, scope));
        let s = &self.servers[server];
        s.adapter.settings(&mut tree, &s.root, scope.map(Path::new));
        tree
    }

    /// Do what an adapter asked for on behalf of `server`.
    pub(crate) fn effects(&mut self, server: usize, effects: Vec<crate::adapter::Effect>) {
        use crate::adapter::Effect;
        for effect in effects {
            match effect {
                Effect::Status { level, text } => {
                    // Servers repeat themselves after every check: only a change is news.
                    if self.servers[server].status.as_ref() != Some(&(level, text.clone())) {
                        self.servers[server].status = Some((level, text.clone()));
                        self.send(ToEmacs::Status {
                            server: self.servers[server].name.clone(),
                            level,
                            text,
                        });
                    }
                }
                Effect::ShowText {
                    title,
                    text,
                    language,
                } => self.send(ToEmacs::ShowText {
                    title,
                    text,
                    language,
                }),
                Effect::OpenUrl(url) => self.send(ToEmacs::OpenUrl { url }),
                Effect::Goto(value) => {
                    let places = crate::digest::locations(
                        &mut crate::digest::Texts::new(&self.docs),
                        &[Response {
                            server,
                            result: value,
                            utf8: self.servers[server].utf8,
                        }],
                    );
                    self.send(ToEmacs::Goto { places });
                }
                Effect::Message { level, text } => {
                    self.message(level, format!("{}: {text}", self.servers[server].name));
                }
                Effect::Run {
                    program,
                    mut args,
                    cwd,
                    env,
                } => {
                    args.insert(0, program);
                    self.send(ToEmacs::Run {
                        command: args,
                        cwd,
                        env,
                    });
                }
                Effect::Ask { question, choices } => {
                    let (labels, effects) = choices.into_iter().unzip();
                    self.ask_user(server, question, labels, false, Question::Adapter(effects));
                }
            }
        }
    }

    /// Put a question to the user. Emacs always answers, with no choice when
    /// the user quits.
    fn ask_user(
        &mut self,
        server: usize,
        question: String,
        choices: Vec<String>,
        unprompted: bool,
        then: Question,
    ) {
        self.next_apply += 1;
        self.asks.insert(self.next_apply, (server, then));
        self.send(ToEmacs::Ask {
            id: self.next_apply,
            question,
            choices,
            unprompted,
        });
    }

    /// window/showMessageRequest: the answer goes back once the user has chosen.
    fn server_question(&mut self, id: usize, request: &Value, params: &Value) {
        let actions: Vec<Value> = params["actions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|action| action["title"].is_string())
            .cloned()
            .collect();
        if actions.is_empty() {
            // Nothing to choose: a message like any other.
            self.servers[id].respond(request, Ok(Value::Null));
            return self.server_notification(id, "window/showMessage", params);
        }
        let question = format!(
            "{}: {}",
            self.servers[id].name,
            params["message"].as_str().unwrap_or_default()
        );
        let titles = actions
            .iter()
            .filter_map(|action| action["title"].as_str().map(String::from))
            .collect();
        let request = request.clone();
        self.ask_user(
            id,
            question,
            titles,
            true,
            Question::Server { request, actions },
        );
    }

    fn settings_changed(&mut self) {
        // Mistakes that were reported once may be reported again after an edit.
        self.reported.retain(|r| !r.contains(".json: "));
        for id in 0..self.servers.len() {
            if self.servers[id].state == State::Ready {
                let settings = self.resolved_settings(id, None);
                self.servers[id].notify(
                    "workspace/didChangeConfiguration",
                    json!({"settings": settings}),
                );
            }
        }
    }

    // ---- capability report

    fn describe(&mut self, path: &str, formatter: Option<&str>) -> String {
        let mut out = String::new();
        let Some(doc) = self.docs.get(path) else {
            return format!(
                "{path}\n\nNot managed: no language in the configuration matches this file.\n"
            );
        };
        let _ = writeln!(
            out,
            "{path}\nlanguage: {}   version: {}\n",
            doc.language, doc.version
        );
        for id in &doc.servers {
            let s = &self.servers[*id];
            let encoding = if s.utf8 { "utf-8" } else { "utf-16" };
            let _ = writeln!(
                out,
                "server {}   state: {}   root: {}   positions: {encoding}   restarts: {}",
                s.name,
                s.state.name(),
                s.root.display(),
                s.restarts
            );
            let _ = writeln!(out, "    root chosen by: {}", s.root_why);
            if let Some(adapter) = &s.config.adapter {
                let _ = writeln!(out, "    adapter: {adapter}");
            }
            if let Some((level, text)) = &s.status {
                let _ = writeln!(
                    out,
                    "    says: {}{}",
                    ["", "error", "warning", "fine"][(*level as usize).min(3)],
                    if text.is_empty() {
                        String::new()
                    } else {
                        format!(", {text}")
                    }
                );
            }
            let unsupported = s.caps.unsupported();
            if !unsupported.is_empty() {
                let _ = writeln!(
                    out,
                    "    offered, not supported: {}",
                    unsupported.join(", ")
                );
            }
            if !s.unhandled.is_empty() {
                let _ = writeln!(
                    out,
                    "    not handled (an adapter would have to): {}",
                    s.unhandled.iter().cloned().collect::<Vec<_>>().join(", ")
                );
            }
        }
        for (name, reason) in &doc.unavailable {
            let _ = writeln!(out, "server {name}   NOT STARTED: {reason}");
        }
        let _ = writeln!(out, "\n{:<20}provided by", "feature");
        for f in FEATURES {
            let providers: Vec<String> = doc
                .servers
                .iter()
                .filter_map(|id| {
                    let s = &self.servers[*id];
                    let (source, _) = s.caps.provides(f, &doc.language, &doc.path)?;
                    let how = if !doc.allows(*id, f.name) {
                        "disabled by config"
                    } else if source == Source::Static {
                        "static"
                    } else {
                        "dynamic"
                    };
                    Some(format!("{} ({how})", s.name))
                })
                .collect();
            let who = if providers.is_empty() {
                "no server".to_string()
            } else {
                providers.join(", ")
            };
            let note = if f.implemented || providers.is_empty() {
                ""
            } else {
                "   [not implemented in fate-lsp yet]"
            };
            let _ = writeln!(out, "{:<20}{who}{note}", f.name);
        }
        let pushing: Vec<String> = doc
            .servers
            .iter()
            .filter(|id| doc.allows(**id, DIAGNOSTICS))
            .map(|id| {
                let s = &self.servers[*id];
                let how = if s
                    .caps
                    .provides(feature(PULL_DIAGNOSTICS), &doc.language, &doc.path)
                    .is_some()
                {
                    "pulled"
                } else {
                    "pushed"
                };
                format!("{} ({how})", s.name)
            })
            .collect();
        let _ = writeln!(
            out,
            "{:<20}{}",
            DIAGNOSTICS,
            if pushing.is_empty() {
                "no server".to_string()
            } else {
                pushing.join(", ")
            }
        );
        let servers = doc.servers.clone();
        let all_commands = self.commands(doc);
        for id in &servers {
            // Later layers win; each value is listed with the layer it came from.
            let mut values: Vec<(String, Value, String)> = vec![];
            for layer in self.settings_layers(*id, Some(path)) {
                let mut flat = vec![];
                crate::settings::leaves(&layer.tree, "", &mut flat);
                for (key, value) in flat.into_iter().filter(|(key, _)| !key.is_empty()) {
                    values.retain(|(k, _, _)| {
                        k != &key
                            && !k.starts_with(&format!("{key}."))
                            && !key.starts_with(&format!("{k}."))
                    });
                    values.push((key, value, layer.name.clone()));
                }
            }
            values.sort_by(|a, b| a.0.cmp(&b.0));
            let commands: Vec<_> = all_commands
                .iter()
                .filter(|c| c.server == self.servers[*id].name)
                .collect();
            let _ = writeln!(
                out,
                "\n--- commands of {}{}",
                self.servers[*id].name,
                if commands.is_empty() {
                    ": none"
                } else {
                    "   (M-x fate-lsp-run-command)"
                }
            );
            for c in commands {
                let title = if c.title == c.id {
                    String::new()
                } else {
                    format!("\"{}\"   ", c.title)
                };
                if self.servers[*id]
                    .adapter
                    .commands()
                    .iter()
                    .any(|a| a.id == c.id)
                {
                    let _ = writeln!(
                        out,
                        "{}   {title}from the adapter, needs: {}",
                        c.id, c.needs
                    );
                } else {
                    let shape = self.servers[*id]
                        .config
                        .commands
                        .get(&c.id)
                        .map_or_default(|k| k.arguments);
                    let _ = writeln!(out, "{}   {title}arguments: {shape:?}", c.id);
                }
            }
            let _ = writeln!(
                out,
                "\n--- settings sent to {} for this file{}",
                self.servers[*id].name,
                if values.is_empty() { ": none" } else { "" }
            );
            for (key, value, layer) in values {
                let _ = writeln!(out, "{key} = {value}   [{layer}]");
            }
        }
        let Some(doc) = self.docs.get(path) else {
            return out;
        };
        let (language, candidates) = (
            doc.language.clone(),
            self.providers(doc, "formatting")
                .iter()
                .map(|p| p.0)
                .collect::<Vec<_>>(),
        );
        if !candidates.is_empty() {
            let line = match self.formatter(path, &language, &candidates, formatter, false) {
                Ok(server) => self.servers[server].name.clone(),
                Err(Ok(choice)) => format!(
                    "not chosen yet; M-x fate-lsp-choose-formatter offers {}",
                    choice["choose"]["options"]
                ),
                Err(Err(problem)) => problem,
            };
            let _ = writeln!(out, "\nformatter: {line}");
        }
        let Some(doc) = self.docs.get(path) else {
            return out;
        };
        for id in &doc.servers {
            let s = &self.servers[*id];
            let _ = writeln!(out, "\n--- {} log (last {} lines)", s.name, s.log.len());
            for line in &s.log {
                let _ = writeln!(out, "{line}");
            }
        }
        out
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
