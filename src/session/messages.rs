//! Requests, notifications and responses from servers, and what adapters
//! make of them.

use std::fmt::Write as _;

use serde_json::{Value, json};
use url::Url;

use super::window::Question;
use super::{MESSAGE_DELAY, Session};
use crate::results::{Fit, Response};
use crate::server::Pending;
use crate::wire::ToEmacs;

impl Session {
    pub(super) fn server_message(&mut self, id: usize, mut message: Value) {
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

    fn server_request(&mut self, id: usize, method: &str, request: &Value, params: &Value) {
        if method == "workspace/applyEdit" {
            return self.apply_edit(id, request, params);
        }
        if method == "window/showMessageRequest" {
            return self.show_message_request(id, request, params);
        }
        if method == "window/showDocument" {
            return self.show_document(id, request, params);
        }
        if method == "workspace/configuration" {
            // Each item is answered for the file it names: settings can differ
            // between the packages of one repository.
            let answers: Vec<Value> = params["items"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| {
                    let scope = crate::results::path_of(&item["scopeUri"]);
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
            | "workspace/codeLens/refresh"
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
        if method == "workspace/codeLens/refresh" {
            self.forget_lenses();
        }
        match method {
            // Emacs asks again for whatever it draws from servers' answers.
            "workspace/inlayHint/refresh"
            | "workspace/codeLens/refresh"
            | "workspace/semanticTokens/refresh" => self.schedule(
                "refresh:inlay-hint".into(),
                MESSAGE_DELAY,
                ToEmacs::Refresh { kind: "inlay-hint" },
            ),
            _ => {}
        }
    }

    pub(super) fn server_notification(&mut self, id: usize, method: &str, params: &Value) {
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
                    let places = crate::results::locations(
                        &mut crate::results::Texts::new(&self.docs),
                        &[Response {
                            server,
                            nth: 0,
                            result: value,
                            utf8: self.servers[server].utf8,
                        }],
                    );
                    self.send(ToEmacs::Goto {
                        places,
                        focus: true,
                    });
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
}
