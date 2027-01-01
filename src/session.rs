//! The session actor. It owns every piece of state and handles one event at a
//! time, so there are no locks and no ordering surprises. Servers and Emacs
//! only ever talk to it through `Event`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::time::Instant;
use url::Url;

use crate::config::Config;
use crate::document::Document;
use crate::server::{Server, State};
use crate::wire::{FromEmacs, ToEmacs};

mod apply_edit;
mod capabilities;
mod code_action;
mod code_lens;
mod completion;
mod configuration;
mod describe;
mod diagnostics;
mod execute_command;
mod formatting;
mod language_features;
mod lifecycle;
mod messages;
mod requests;
mod text_document_sync;
mod window;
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

const MESSAGE_DELAY: Duration = Duration::from_millis(250);
/// File changes are collected this long, so a branch switch is one notification.
const FILES_DELAY: Duration = Duration::from_millis(200);

pub struct Session {
    config: Config,
    events: UnboundedSender<Event>,
    out: UnboundedSender<String>,
    servers: Vec<Server>,
    docs: HashMap<String, Document>,
    completion: Option<completion::Completion>,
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
    unopened_diagnostics: HashMap<(usize, String), Value>,
    requests: Vec<requests::PendingRequest>,
    /// The code actions last listed for Emacs, by index.
    actions: Vec<(usize, Value)>,
    applies: apply_edit::Applies,
    next_id: u64,
    /// Questions Emacs has been asked: id -> (server, what the answer is for).
    questions: HashMap<u64, (usize, window::Question)>,
    /// Project roots with a watcher thread.
    watched: std::collections::HashSet<std::path::PathBuf>,
    /// File changes not yet reported to servers, and when they will be.
    file_changes: HashMap<std::path::PathBuf, u8>,
    files_due: Option<Instant>,
    settings: crate::settings::Files,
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
            completion: None,
            reported: HashSet::default(),
            outbox: HashMap::new(),
            diagnostics_due: HashMap::new(),
            progress: BTreeMap::new(),
            sent_progress: vec![],
            pulls: HashMap::new(),
            unopened_diagnostics: HashMap::new(),
            requests: vec![],
            actions: vec![],
            applies: HashMap::new(),
            next_id: 0,
            questions: HashMap::new(),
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
            Event::Emacs(FromEmacs::Renamed { from, to }) => self.did_rename(&from, &to),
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
                match self.questions.remove(&id) {
                    Some((server, window::Question::Adapter(mut choices))) => {
                        if let Some(chosen) = choice.filter(|c| *c < choices.len()) {
                            self.effects(server, choices.swap_remove(chosen));
                        }
                    }
                    Some((server, window::Question::Server { request, actions })) => {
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
}
