//! Requests fate-lsp sends for the user, whatever their method: to which
//! servers, cancelling and retrying them, and waiting for the responses.
//!
//! Each goes to one or more servers and is answered to Emacs with a single
//! `result` once all of them have responded. Editing the buffer cancels the
//! requests made for the old text.

use std::collections::HashMap;
use std::mem::{Discriminant, discriminant};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::Session;
use super::language_features::{self as features, Recipient, Request};
use crate::caps::feature;
use crate::digest::{self, Response, Texts};
use crate::server::Pending;
use crate::wire::{Pos, ToEmacs};

/// A request some servers have yet to respond to.
pub(super) struct PendingRequest {
    id: u64,
    request: Request,
    /// What Emacs asked for, which can take several requests.
    asked: Discriminant<Request>,
    path: String,
    /// What Emacs asks about, if not about all of the document.
    range: Option<(Pos, Pos)>,
    method: &'static str,
    /// What each server was sent, to retry it.
    params: Vec<(usize, Value)>,
    waiting: Vec<(usize, i64)>,
    /// Requests to retry, still in `waiting`, and when.
    retries: Vec<(Instant, usize, i64)>,
    tried: u32,
    /// One entry per server that has responded.
    responses: Vec<(usize, Result<Value, String>)>,
}

/// An edit Emacs has been asked to apply, and what happens once it answers.
pub(super) enum Apply {
    /// The server asked with workspace/applyEdit and wants to know the outcome.
    ServerRequest { server: usize, request: Value },
    /// A code action's edit; its command, if any, runs afterwards.
    Action {
        id: u64,
        path: String,
        server: usize,
        command: Value,
    },
}

/// How long to wait before retrying a request a busy server refused, and how often.
const RETRY_DELAY: Duration = Duration::from_millis(500);
const MAX_RETRIES: u32 = 20;

/// ContentModified and ServerCancelled: what the server knows changed while it
/// was computing, as when a project is loaded again. It expects a retry.
fn is_busy(error: &Value) -> bool {
    matches!(error["code"].as_i64(), Some(-32802 | -32801))
}

impl PendingRequest {
    fn new(id: u64, request: Request, path: String) -> PendingRequest {
        PendingRequest {
            id,
            asked: discriminant(&request),
            method: request.method(&Value::Null, None),
            request,
            path,
            range: None,
            params: vec![],
            waiting: vec![],
            retries: vec![],
            tried: 0,
            responses: vec![],
        }
    }
}

impl Session {
    fn finish(&self, id: u64, value: Value) {
        self.send(ToEmacs::Result {
            id,
            error: None,
            value,
        });
    }

    fn fail(&self, id: u64, error: impl Into<String>) {
        self.send(ToEmacs::Result {
            id,
            error: Some(error.into()),
            value: Value::Null,
        });
    }

    /// Cancel the requests matching `which`; Emacs is told so its callbacks do not leak.
    fn cancel_requests(&mut self, why: &str, which: impl Fn(&PendingRequest) -> bool) {
        let (cancelled, kept) = std::mem::take(&mut self.requests)
            .into_iter()
            .partition(|r| which(r));
        self.requests = kept;
        for pending in cancelled {
            for (server, request) in pending.waiting {
                self.servers[server].cancel(request);
            }
            self.fail(pending.id, why);
        }
    }

    pub(super) fn cancel_requests_for_edit(&mut self, path: &str) {
        self.cancel_requests("superseded by an edit", |r| {
            r.path == path && !r.request.survives_edits()
        });
    }

    pub(super) fn cancel_requests_of(&mut self, path: &str) {
        self.cancel_requests("the buffer was closed", |r| r.path == path);
    }

    pub(super) fn cancel_semantic_tokens(&mut self) {
        self.cancel_requests("superseded", |r| {
            matches!(r.request, Request::SemanticTokens)
        });
    }

    #[allow(clippy::too_many_arguments)] // the fields of the `request` message
    pub(super) fn request(
        &mut self,
        id: u64,
        path: String,
        version: i32,
        kind: &str,
        start: Option<Pos>,
        end: Option<Pos>,
        args: Value,
    ) {
        let request = match Request::deserialize(json!({"kind": kind, "args": args})) {
            Ok(request) => request,
            Err(problem) => return self.fail(id, format!("{kind}: {problem}")),
        };
        let asked = discriminant(&request);
        // What the user has set going is left to finish.
        if !matches!(
            request,
            Request::CodeActionResolve { .. } | Request::ExecuteCommand { .. }
        ) {
            self.cancel_requests("superseded", |r| r.asked == asked && r.path == path);
        }
        let Some(doc) = self.docs.get(&path) else {
            return self.fail(id, "this buffer has no language server");
        };
        let request = match request {
            Request::CompletionItemResolve { label, .. } => {
                return self.resolve_completion(id, path, label);
            }
            _ if doc.version != version => return self.fail(id, "superseded by an edit"),
            Request::CodeActionResolve { index, .. } => {
                return self.execute_action(id, path, index);
            }
            Request::ExecuteCommand { command, .. } => {
                return self.run_user_command(id, path, command, start);
            }
            Request::IncomingCalls => Request::PrepareCallHierarchy { incoming: true },
            Request::OutgoingCalls => Request::PrepareCallHierarchy { incoming: false },
            request => request,
        };
        let Some(feature) = request.feature() else {
            return self.fail(id, format!("{kind}: not a request for Emacs to make"));
        };
        let mut providers = self.providers(doc, feature);
        if providers.is_empty() {
            return self.fail(id, format!("no server provides {feature} here"));
        }
        // Formatting is done by one server, and which one is the user's choice.
        if let Request::Formatting(args) | Request::RangeFormatting(args) = &request {
            let language = doc.language.clone();
            let candidates: Vec<usize> = providers.iter().map(|p| p.0).collect();
            match self.formatter(
                &path,
                &language,
                &candidates,
                args.server.as_deref(),
                args.choose,
            ) {
                Ok(server) => providers.retain(|p| p.0 == server),
                Err(Ok(choice)) => return self.finish(id, choice),
                Err(Err(problem)) => return self.fail(id, problem),
            }
        }
        if !request.is_for_all_providers() {
            providers.truncate(1);
        }
        let doc = &self.docs[&path];
        let range = start.zip(end);
        let (server, _, options) = &providers[0];
        // Emacs asks for the lines it shows. A server that can gives no more
        // than those; what one that cannot has said is kept for the next ones.
        if let (Request::SemanticTokens, Some((first, last))) = (&request, range)
            && let Some((from, version, tokens)) = &doc.tokens
            && (from, *version) == (server, doc.version)
        {
            let tokens = digest::tokens_between(tokens, first.0, last.0);
            return self.finish(id, digest::with_legend(tokens, &options["legend"]));
        }
        let method = request.method(options, range);
        let params: Vec<(usize, Value)> = providers
            .iter()
            .filter_map(|(server, _, options)| {
                let params = request.params(&Recipient {
                    server: *server,
                    utf8: self.servers[*server].utf8,
                    options,
                    doc,
                    start: start.unwrap_or((0, 0)),
                    range,
                });
                Some((*server, params?))
            })
            .collect();
        if params.is_empty() {
            return self.finish(id, Value::Null); // nobody to ask
        }
        self.requests.push(PendingRequest {
            asked,
            range,
            method,
            ..PendingRequest::new(id, request, path)
        });
        self.send_request(params);
    }

    /// The server that formats `path`, out of `candidates`, which are not
    /// empty. `chosen` is the one Emacs is configured with, if any; with
    /// `choose` the choice is offered even so. `Err(Ok(..))` asks Emacs to let
    /// the user choose; `Err(Err(..))` says why nobody will format.
    pub(super) fn formatter(
        &mut self,
        path: &str,
        language: &str,
        candidates: &[usize],
        chosen: Option<&str>,
        choose: bool,
    ) -> Result<usize, Result<Value, String>> {
        let names: Vec<&str> = candidates
            .iter()
            .map(|id| self.servers[*id].name.as_str())
            .collect();
        let choice = Err(Ok(
            json!({"choose": {"options": names, "current": chosen, "language": language}}),
        ));
        if choose {
            return choice;
        }
        if let Some(name) = chosen {
            let found = candidates.iter().find(|id| self.servers[**id].name == name);
            return found.copied().ok_or_else(|| Err(format!("the formatter is set to \"{name}\", which does not offer formatting here; the servers that do: {}", names.join(", "))));
        }
        // VS Code's own setting, for projects that are already set up for it.
        // One that names something else (Prettier is not a language server) is ignored.
        let tree = self.settings_tree(candidates[0], Some(path));
        let block = &tree[format!("[{language}]")]["editor"]["defaultFormatter"];
        if let Some(extension) = block
            .as_str()
            .or(tree["editor"]["defaultFormatter"].as_str())
            && let Some(id) = candidates
                .iter()
                .find(|id| self.servers[**id].config.vscode_extension.as_deref() == Some(extension))
        {
            return Ok(*id);
        }
        if candidates.len() == 1 {
            Ok(candidates[0])
        } else {
            choice
        }
    }

    /// Send the request last added to `requests` to these servers.
    fn send_request(&mut self, params: Vec<(usize, Value)>) {
        let pending = self.requests.last_mut().expect("just added");
        let id = pending.id;
        for (server, params) in &params {
            let request = self.servers[*server].request(
                pending.method,
                params.clone(),
                Pending::Request { id },
            );
            pending.waiting.push((*server, request));
        }
        pending.params = params;
    }

    /// Go on with a request to `server`, about something it gave.
    fn send_to(
        &mut self,
        server: usize,
        id: u64,
        request: Request,
        path: String,
        params: Vec<Value>,
    ) {
        self.requests.push(PendingRequest::new(id, request, path));
        self.send_request(params.into_iter().map(|p| (server, p)).collect());
    }

    pub(super) fn response(&mut self, server: usize, request: i64, id: u64, message: &mut Value) {
        let Some(pending) = self.requests.iter_mut().find(|r| r.id == id) else {
            return;
        };
        let error = &message["error"];
        // The text is the same, as an edit would have cancelled the request.
        if is_busy(error) && !pending.request.has_effects() && pending.tried < MAX_RETRIES {
            pending.tried += 1;
            pending
                .retries
                .push((Instant::now() + RETRY_DELAY, server, request));
            return;
        }
        pending.waiting.retain(|w| *w != (server, request));
        let response = if error.is_null() {
            Ok(message["result"].take())
        } else {
            let text = error["message"]
                .as_str()
                .unwrap_or("request failed")
                .to_string();
            self.servers[server].log(format!("{} failed: {text}", pending.method));
            Err(text)
        };
        pending.responses.push((server, response));
        self.finish_if_answered(id);
    }

    /// When the next request is retried.
    pub(super) fn retry_due(&self) -> Option<Instant> {
        self.requests
            .iter()
            .flat_map(|r| r.retries.iter().map(|(at, ..)| *at))
            .min()
    }

    pub(super) fn send_retries(&mut self, now: Instant) {
        for pending in &mut self.requests {
            for (_, server, old) in pending.retries.extract_if(.., |(at, ..)| *at <= now) {
                let sent = pending.params.iter().find(|(s, _)| *s == server);
                let slot = pending.waiting.iter_mut().find(|w| **w == (server, old));
                // Not if the server has died since.
                if let (Some((_, params)), Some(slot)) = (sent, slot) {
                    slot.1 = self.servers[server].request(
                        pending.method,
                        params.clone(),
                        Pending::Request { id: pending.id },
                    );
                }
            }
        }
    }

    /// A server died: its outstanding responses will never come.
    pub(super) fn requests_lost_server(&mut self, server: usize) {
        let mut ids = vec![];
        for pending in &mut self.requests {
            let before = pending.waiting.len();
            pending.waiting.retain(|(s, _)| *s != server);
            if pending.waiting.len() < before {
                let error = Err("the server exited".to_string());
                pending.responses.push((server, error));
                ids.push(pending.id);
            }
        }
        for id in ids {
            self.finish_if_answered(id);
        }
    }

    fn finish_if_answered(&mut self, id: u64) {
        let Some(index) = self
            .requests
            .iter()
            .position(|r| r.id == id && r.waiting.is_empty())
        else {
            return;
        };
        let mut pending = self.requests.remove(index);
        let mut answers = std::mem::take(&mut pending.responses);
        if let Some(doc) = self.docs.get(&pending.path) {
            // Merge in the order the language lists its servers, not arrival order.
            answers.sort_by_key(|(server, _)| doc.servers.iter().position(|s| s == server));
        }
        let mut error = None;
        let mut responses = vec![];
        for (server, answer) in answers {
            match answer {
                Ok(Value::Null) => {}
                Ok(result) => responses.push(Response {
                    server,
                    result,
                    utf8: self.servers[server].utf8,
                }),
                Err(e) => error = error.or(Some(e)),
            }
        }
        match error {
            Some(error) if responses.is_empty() => self.fail(id, error),
            _ => self.handle_result(pending, responses),
        }
    }

    /// Every server has responded: tell Emacs, or go on to what is next.
    fn handle_result(&mut self, pending: PendingRequest, responses: Vec<Response>) {
        let PendingRequest {
            id, request, path, ..
        } = pending;
        let first = responses.first();
        let doc = self.docs.get(&path);
        let mut texts = Texts::new(&self.docs);
        let value = match request {
            Request::Hover => features::hover(&responses),
            Request::SignatureHelp => first.map_or(Value::Null, |r| digest::signature(&r.result)),
            Request::Definition
            | Request::Declaration
            | Request::TypeDefinition
            | Request::Implementation => digest::locations(&mut texts, &responses),
            Request::References => features::references(&mut texts, &path, &responses),
            Request::DocumentHighlight => doc.map_or(json!([]), |doc| {
                features::document_highlight(doc, &responses)
            }),
            Request::DocumentSymbol => first.zip(doc).map_or(json!([]), |(r, doc)| {
                digest::symbols(doc, &r.result, r.utf8)
            }),
            Request::WorkspaceSymbol { .. } => features::workspace_symbol(&mut texts, &responses),
            Request::InlayHint => doc.map_or(json!([]), |doc| digest::inlay_hints(doc, &responses)),
            Request::SemanticTokens => first.map_or(Value::Null, |r| {
                self.semantic_tokens(&path, pending.range, r)
            }),
            Request::Formatting(_) | Request::RangeFormatting(_) => {
                features::formatting(&mut texts, &path, &responses)
            }
            Request::PrepareRename => {
                match features::prepare_rename(&mut texts, &path, &responses) {
                    Ok(value) => value,
                    Err(problem) => return self.fail(id, problem),
                }
            }
            Request::Rename { .. } => match features::rename(&mut texts, &responses) {
                Ok(value) => value,
                Err(problem) => return self.fail(id, problem),
            },
            Request::PrepareCallHierarchy { incoming } => {
                let items: Vec<Value> = responses
                    .iter()
                    .flat_map(Response::items)
                    .map(|item| json!({"item": item}))
                    .collect();
                let Some(Response { server, .. }) = first.filter(|_| !items.is_empty()) else {
                    return self.finish(id, Value::Null); // nothing here that calls
                };
                let request = if incoming {
                    Request::IncomingCalls
                } else {
                    Request::OutgoingCalls
                };
                return self.send_to(*server, id, request, path, items);
            }
            Request::IncomingCalls => features::calls(&mut texts, &responses, true),
            Request::OutgoingCalls => features::calls(&mut texts, &responses, false),
            Request::CodeAction(args) => {
                self.list_actions(responses, args.is_some_and(|args| args.peek))
            }
            Request::CodeActionResolve { server, action, .. } => {
                let action = first.map_or(&action, |r| &r.result);
                return self.apply_action(id, path, server, action);
            }
            Request::CompletionItemResolve { server, item, .. } => {
                let item = first.map_or(&item, |r| &r.result);
                json!({
                    "doc": digest::markup(&item["documentation"]),
                    "detail": item["detail"],
                    "edits": digest::text_edits(&mut texts, &path, &item["additionalTextEdits"], self.servers[server].utf8),
                })
            }
            Request::ExecuteCommand { title, .. } => {
                let text = first.and_then(|r| r.result.as_str());
                if let (Some(title), Some(text)) = (title, text.filter(|t| !t.trim().is_empty())) {
                    self.send(ToEmacs::ShowText {
                        title,
                        text: text.to_string(),
                        language: "",
                    });
                }
                json!(true)
            }
            Request::Custom {
                server, command, ..
            } => {
                let result = first.map_or(&Value::Null, |r| &r.result);
                let effects = self.servers[server].adapter.result(&command, result);
                self.effects(server, effects);
                json!(true)
            }
        };
        self.finish(id, value);
    }

    fn semantic_tokens(
        &mut self,
        path: &str,
        range: Option<(Pos, Pos)>,
        response: &Response,
    ) -> Value {
        let Some(doc) = self.docs.get(path) else {
            return Value::Null;
        };
        // The numbers in the result index the names the server gave at start.
        let options = self
            .providers(doc, "semantic-tokens")
            .into_iter()
            .find(|(server, ..)| *server == response.server)
            .map_or(Value::Null, |(_, _, options)| options);
        let tokens = digest::semantic_tokens(doc, &response.result, response.utf8);
        let (first, last) = range.map_or((0, u32::MAX), |(start, end)| (start.0, end.0));
        let shown = digest::tokens_between(&tokens, first, last);
        let value = digest::with_legend(shown, &options["legend"]);
        // Nothing at all is what a server still loading says.
        let all = range.is_some() && !features::gives_ranges(&options);
        if all && !tokens.is_empty() {
            let kept = Some((response.server, doc.version, tokens));
            self.docs.get_mut(path).expect("found above").tokens = kept;
        }
        value
    }

    fn list_actions(&mut self, responses: Vec<Response>, peek: bool) -> Value {
        let actions: Vec<(usize, Value)> = responses
            .into_iter()
            .flat_map(|r| {
                let items = match r.result {
                    Value::Array(items) => items,
                    _ => vec![],
                };
                items.into_iter().map(move |action| (r.server, action))
            })
            .filter(|(_, action)| action["disabled"].is_null())
            .collect();
        let listed = actions
            .iter()
            .enumerate()
            .map(|(index, (server, a))| json!({"index": index, "title": a["title"], "kind": a["kind"], "preferred": a["isPreferred"] == true, "server": self.servers[*server].name}))
            .collect();
        // A look (the hint that a fix exists) must not replace the
        // actions the user is choosing from: they are run by index.
        if !peek {
            self.actions = actions;
        }
        listed
    }

    // ---- completion resolve

    fn resolve_completion(&mut self, id: u64, path: String, label: String) {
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

    // ---- code actions: resolve, then edit, then command

    fn execute_action(&mut self, id: u64, path: String, index: usize) {
        let Some((server, action)) = self.actions.get(index).cloned() else {
            return self.fail(id, "no such code action");
        };
        let lazy = action["edit"].is_null() && !action["command"].is_string();
        let resolves = self.servers[server]
            .caps
            .provides(feature("code-action"), "", "")
            .is_some_and(|(_, o)| o["resolveProvider"] == true);
        if lazy && resolves {
            let params = vec![action.clone()];
            let request = Request::CodeActionResolve {
                index,
                server,
                action,
            };
            self.send_to(server, id, request, path, params);
        } else {
            self.apply_action(id, path, server, &action);
        }
    }

    fn apply_action(&mut self, id: u64, path: String, server: usize, action: &Value) {
        // A bare Command has its name in "command"; a CodeAction has an object there.
        let command = if action["command"].is_string() {
            action.clone()
        } else {
            action["command"].clone()
        };
        let edit = &action["edit"];
        if edit.is_null() {
            return self.run_command(id, path, server, &command);
        }
        let mut texts = Texts::new(&self.docs);
        if let Err(problem) = texts.check_current(edit) {
            return self.fail(id, problem);
        }
        let converted = digest::workspace_edit(&mut texts, edit, self.servers[server].utf8);
        self.next_apply += 1;
        self.applies.insert(
            self.next_apply,
            Apply::Action {
                id,
                path,
                server,
                command,
            },
        );
        self.send(ToEmacs::ApplyEdit {
            id: self.next_apply,
            label: action["title"]
                .as_str()
                .unwrap_or("code action")
                .to_string(),
            edit: converted,
        });
    }

    /// A command from the buffer's list, run by the user.
    fn run_user_command(&mut self, id: u64, path: String, name: String, start: Option<Pos>) {
        use crate::config::Arguments;
        let doc = &self.docs[&path];
        let Some(info) = self.commands(doc).into_iter().find(|c| c.id == name) else {
            return self.fail(id, format!("no server offers the command `{name}` here"));
        };
        let Some(server) = doc
            .servers
            .iter()
            .copied()
            .find(|s| self.servers[*s].name == info.server)
        else {
            return;
        };
        // An adapter's command is a request of the server's own.
        let (line, character) = doc.to_lsp(start.unwrap_or((0, 0)), self.servers[server].utf8);
        let target = crate::adapter::Target {
            uri: doc.uri.as_str(),
            start: json!({"line": line, "character": character}),
        };
        if let Some((method, params)) = self.servers[server].adapter.run(&name, &target) {
            let request = Request::Custom {
                method,
                server,
                command: name,
            };
            return self.send_to(server, id, request, path, vec![params]);
        }
        let shape = self.servers[server]
            .config
            .commands
            .get(&name)
            .map_or_default(|c| c.arguments);
        let arguments = match shape {
            Arguments::None => json!([]),
            Arguments::Uri => json!([doc.uri.as_str()]),
            Arguments::Path => json!([doc.path]),
            Arguments::Document => json!([{"uri": doc.uri.as_str(), "version": doc.version}]),
            Arguments::TextDocument => json!([{"textDocument": {"uri": doc.uri.as_str()}}]),
        };
        // Run by the user, so text it answers with is for the user to read.
        let params = json!({"command": name, "arguments": arguments});
        let request = Request::ExecuteCommand {
            command: name,
            title: Some(info.title),
        };
        self.send_to(server, id, request, path, vec![params]);
    }

    fn run_command(&mut self, id: u64, path: String, server: usize, command: &Value) {
        if command.is_null() {
            return self.finish(id, json!(true));
        }
        let params = json!({"command": command["command"], "arguments": command["arguments"]});
        let request = Request::ExecuteCommand {
            command: command["command"].as_str().unwrap_or_default().into(),
            title: None,
        };
        self.send_to(server, id, request, path, vec![params]);
    }

    // ---- workspace edits

    /// workspace/applyEdit: the answer goes back once Emacs has tried.
    pub(super) fn server_apply_edit(&mut self, server: usize, request: &Value, params: &Value) {
        if Texts::new(&self.docs)
            .check_current(&params["edit"])
            .is_err()
        {
            return self.servers[server].respond(
                request,
                Ok(json!({"applied": false, "failureReason": "document changed"})),
            );
        }
        let edit = digest::workspace_edit(
            &mut Texts::new(&self.docs),
            &params["edit"],
            self.servers[server].utf8,
        );
        self.next_apply += 1;
        self.applies.insert(
            self.next_apply,
            Apply::ServerRequest {
                server,
                request: request.clone(),
            },
        );
        self.send(ToEmacs::ApplyEdit {
            id: self.next_apply,
            label: params["label"]
                .as_str()
                .unwrap_or(&self.servers[server].name)
                .to_string(),
            edit,
        });
    }

    pub(super) fn applied(&mut self, apply: u64, ok: bool) {
        match self.applies.remove(&apply) {
            Some(Apply::ServerRequest { server, request }) => {
                self.servers[server].respond(&request, Ok(json!({"applied": ok})));
            }
            Some(Apply::Action { id, .. }) if !ok => self.fail(id, "the edit could not be applied"),
            Some(Apply::Action {
                id,
                path,
                server,
                command,
            }) => self.run_command(id, path, server, &command),
            None => {}
        }
    }
}

pub(super) type Applies = HashMap<u64, Apply>;
