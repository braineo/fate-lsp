//! Requests fate-lsp sends for the user, whatever their method: to which
//! servers, cancelling and retrying them, and waiting for the responses.
//!
//! Each goes to one or more servers and is answered to Emacs with a single
//! `result` once all of them have responded. Editing the buffer cancels the
//! requests made for the old text.

use std::mem::{Discriminant, discriminant};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::Session;
use super::language_features::{self as features, Recipient, Request};
use crate::caps::Feature;
use crate::results::{self, Response, Texts};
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
    waiting: Vec<Waiting>,
    /// Requests to retry, still in `waiting`, and when.
    retries: Vec<(Instant, Waiting)>,
    tried: u32,
    /// One entry per response: which of `params` it is about, and what it says.
    responses: Vec<(usize, Result<Value, String>)>,
}

/// A request without a response so far.
#[derive(Clone, Copy, PartialEq)]
struct Waiting {
    server: usize,
    request: i64,
    /// Which of the params it was sent with.
    nth: usize,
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
    pub(super) fn finish(&self, id: u64, value: Value) {
        self.send(ToEmacs::Result {
            id,
            error: None,
            value,
        });
    }

    pub(super) fn fail(&self, id: u64, error: impl Into<String>) {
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
            for Waiting {
                server, request, ..
            } in pending.waiting
            {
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

    pub(super) fn cancel_code_lenses(&mut self) {
        self.cancel_requests("superseded", |r| {
            r.asked == discriminant(&Request::CodeLens)
        });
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
            Request::CodeActionResolve { .. }
                | Request::ExecuteCommand { .. }
                | Request::RunCodeLens { .. }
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
            Request::RunCodeLens { index, title } => {
                return self.run_code_lens(id, path, index, &title);
            }
            // The lenses of this text are known: those now in view get a command.
            Request::CodeLens if doc.lenses.as_ref().is_some_and(|(v, _)| *v == version) => {
                return self.resolve_code_lenses(id, path, start.zip(end));
            }
            Request::Supertypes => Request::PrepareTypeHierarchy { supertypes: true },
            Request::Subtypes => Request::PrepareTypeHierarchy { supertypes: false },
            Request::IncomingCalls => Request::PrepareCallHierarchy { incoming: true },
            Request::OutgoingCalls => Request::PrepareCallHierarchy { incoming: false },
            request => request,
        };
        let Some(feature) = request.feature() else {
            return self.fail(id, format!("{kind}: not a request for Emacs to make"));
        };
        let mut providers = self.providers(doc, feature);
        if providers.is_empty() {
            return self.fail(id, format!("no server provides {} here", feature.name()));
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
        // A link is looked for at one place.
        let range = match request {
            Request::DocumentLink => start.map(|at| (at, at)),
            _ => start.zip(end),
        };
        let (server, _, options) = &providers[0];
        // Emacs asks for the lines it shows. A server that can gives no more
        // than those; what one that cannot has said is kept for the next ones.
        if let (Request::SemanticTokens, Some((first, last))) = (&request, range)
            && let Some((from, version, tokens)) = &doc.tokens
            && (from, *version) == (server, doc.version)
        {
            let tokens = results::tokens_between(tokens, first.0, last.0);
            return self.finish(id, results::with_legend(tokens, &options["legend"]));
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

    /// Send the request last added to `requests` to these servers.
    fn send_request(&mut self, params: Vec<(usize, Value)>) {
        let pending = self.requests.last_mut().expect("just added");
        let id = pending.id;
        for (nth, (server, params)) in params.iter().enumerate() {
            let request = self.servers[*server].request(
                pending.method,
                params.clone(),
                Pending::Request { id },
            );
            pending.waiting.push(Waiting {
                server: *server,
                request,
                nth,
            });
        }
        pending.params = params;
    }

    /// Go on with a request to `server`, about something it gave.
    pub(super) fn send_to(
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
        let Some(waiting) = pending
            .waiting
            .iter()
            .copied()
            .find(|w| (w.server, w.request) == (server, request))
        else {
            return;
        };
        let error = &message["error"];
        // The text is the same, as an edit would have cancelled the request.
        if is_busy(error) && !pending.request.has_effects() && pending.tried < MAX_RETRIES {
            pending.tried += 1;
            pending
                .retries
                .push((Instant::now() + RETRY_DELAY, waiting));
            return;
        }
        pending.waiting.retain(|w| *w != waiting);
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
        pending.responses.push((waiting.nth, response));
        self.finish_if_answered(id);
    }

    /// When the next request is retried.
    pub(super) fn retry_due(&self) -> Option<Instant> {
        self.requests
            .iter()
            .flat_map(|r| r.retries.iter().map(|(at, _)| *at))
            .min()
    }

    pub(super) fn send_retries(&mut self, now: Instant) {
        for pending in &mut self.requests {
            for (_, old) in pending.retries.extract_if(.., |(at, _)| *at <= now) {
                let Waiting { server, nth, .. } = old;
                let sent = pending.params.get(nth);
                let slot = pending.waiting.iter_mut().find(|w| **w == old);
                // Not if the server has died since.
                if let (Some((_, params)), Some(slot)) = (sent, slot) {
                    slot.request = self.servers[server].request(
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
            let lost = pending.waiting.extract_if(.., |w| w.server == server);
            let before = pending.responses.len();
            pending
                .responses
                .extend(lost.map(|w| (w.nth, Err("the server exited".to_string()))));
            if pending.responses.len() > before {
                ids.push(pending.id);
            }
        }
        for id in ids {
            self.finish_if_answered(id);
        }
    }

    pub(super) fn finish_if_answered(&mut self, id: u64) {
        let Some(index) = self
            .requests
            .iter()
            .position(|r| r.id == id && r.waiting.is_empty())
        else {
            return;
        };
        let mut pending = self.requests.remove(index);
        let mut answers = std::mem::take(&mut pending.responses);
        // Merge in the order they were sent, which is that of the language's
        // servers, not arrival order.
        answers.sort_by_key(|(nth, _)| *nth);
        let mut error = None;
        let mut responses = vec![];
        for (nth, answer) in answers {
            let server = pending.params[nth].0;
            match answer {
                Ok(Value::Null) => {}
                Ok(result) => responses.push(Response {
                    server,
                    nth,
                    result,
                    utf8: self.servers[server].utf8,
                }),
                Err(e) => error = error.or(Some(e)),
            }
        }
        match error {
            // A lens without its command is left out; the others are shown.
            Some(error)
                if responses.is_empty()
                    && !matches!(pending.request, Request::CodeLensResolve { .. }) =>
            {
                self.fail(id, error);
            }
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
            Request::SignatureHelp => first.map_or(Value::Null, |r| results::signature(&r.result)),
            Request::Definition
            | Request::Declaration
            | Request::TypeDefinition
            | Request::Implementation => results::locations(&mut texts, &responses),
            Request::References => features::references(&mut texts, &path, &responses),
            Request::DocumentHighlight => doc.map_or(json!([]), |doc| {
                features::document_highlight(doc, &responses)
            }),
            Request::DocumentSymbol => first.zip(doc).map_or(json!([]), |(r, doc)| {
                results::symbols(doc, &r.result, r.utf8)
            }),
            Request::WorkspaceSymbol { .. } => features::workspace_symbol(&mut texts, &responses),
            Request::InlayHint => {
                doc.map_or(json!([]), |doc| results::inlay_hints(doc, &responses))
            }
            Request::SemanticTokens => first.map_or(Value::Null, |r| {
                self.semantic_tokens(&path, pending.range, r)
            }),
            Request::Formatting(_)
            | Request::RangeFormatting(_)
            | Request::OnTypeFormatting { .. } => {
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
            Request::PrepareTypeHierarchy { supertypes } => {
                let items: Vec<Value> = responses
                    .iter()
                    .flat_map(Response::items)
                    .map(|item| json!({"item": item}))
                    .collect();
                let Some(Response { server, .. }) = first.filter(|_| !items.is_empty()) else {
                    return self.finish(id, Value::Null); // not a type
                };
                let request = if supertypes {
                    Request::Supertypes
                } else {
                    Request::Subtypes
                };
                return self.send_to(*server, id, request, path, items);
            }
            Request::Supertypes | Request::Subtypes => features::types(&mut texts, &responses),
            Request::CodeLens => {
                self.keep_code_lenses(&path, responses);
                return self.resolve_code_lenses(id, path, pending.range);
            }
            Request::CodeLensResolve { indices } => {
                return self.code_lenses_resolved(id, &path, &indices, responses);
            }
            Request::FoldingRange => features::folding_ranges(&responses),
            Request::SelectionRange => first
                .zip(doc)
                .map_or(json!([]), |(r, doc)| features::selection_ranges(doc, r)),
            Request::DocumentLink => {
                let found = doc.zip(pending.range).and_then(|(doc, (at, _))| {
                    responses.iter().find_map(|r| {
                        let link = features::link_at(r, doc.to_lsp(at, r.utf8))?;
                        Some((r.server, link.clone()))
                    })
                });
                let Some((server, link)) = found else {
                    return self.finish(id, Value::Null);
                };
                if link["target"].is_null() {
                    let request = Request::DocumentLinkResolve { server };
                    return self.send_to(server, id, request, path, vec![link]);
                }
                return self.follow_link(id, server, &link);
            }
            Request::DocumentLinkResolve { server } => {
                let link = first.map_or(Value::Null, |r| r.result.clone());
                return self.follow_link(id, server, &link);
            }
            Request::WillSaveWaitUntil => features::will_save(&mut texts, &path, &responses),
            Request::WillRenameFiles { .. } => {
                match features::will_rename(&mut texts, &responses) {
                    Ok(value) => value,
                    Err(problem) => return self.fail(id, problem),
                }
            }
            Request::IncomingCalls => features::calls(&mut texts, &responses, true),
            Request::OutgoingCalls => features::calls(&mut texts, &responses, false),
            Request::CodeAction(args) => {
                self.list_actions(responses, args.is_some_and(|args| args.automatic))
            }
            Request::CodeActionResolve { server, action, .. } => {
                let action = first.map_or(&action, |r| &r.result);
                return self.apply_action(id, path, server, action);
            }
            Request::CompletionItemResolve { server, item, .. } => {
                let item = first.map_or(&item, |r| &r.result);
                json!({
                    "doc": results::markup(&item["documentation"]),
                    "detail": item["detail"],
                    "edits": results::text_edits(&mut texts, &path, &item["additionalTextEdits"], self.servers[server].utf8),
                })
            }
            Request::RunCodeLens { .. } => Value::Null, // goes on as ExecuteCommand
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

    /// Go where a link leads.
    fn follow_link(&mut self, id: u64, server: usize, link: &Value) {
        match link["target"].as_str() {
            None => self.fail(id, "the server does not say where this link leads"),
            Some(target) if self.show_uri(server, target, &Value::Null, true) => {
                self.finish(id, json!(true));
            }
            Some(target) => self.fail(id, format!("no way to open {target}")),
        }
    }

    /// Ask for the commands of the lenses at `indices`, for an answer to
    /// what Emacs asked with `CodeLens`.
    pub(super) fn send_lens_requests(
        &mut self,
        id: u64,
        path: String,
        indices: Vec<usize>,
        params: Vec<(usize, Value)>,
    ) {
        self.requests.push(PendingRequest {
            asked: discriminant(&Request::CodeLens),
            ..PendingRequest::new(id, Request::CodeLensResolve { indices }, path)
        });
        self.send_request(params);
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
            .providers(doc, Feature::SemanticTokens)
            .into_iter()
            .find(|(server, ..)| *server == response.server)
            .map_or(Value::Null, |(_, _, options)| options);
        let tokens = results::semantic_tokens(doc, &response.result, response.utf8);
        let (first, last) = range.map_or((0, u32::MAX), |(start, end)| (start.0, end.0));
        let shown = results::tokens_between(&tokens, first, last);
        let value = results::with_legend(shown, &options["legend"]);
        // Nothing at all is what a server still loading says.
        let all = range.is_some() && !features::gives_ranges(&options);
        if all && !tokens.is_empty() {
            let kept = Some((response.server, doc.version, tokens));
            self.docs.get_mut(path).expect("found above").tokens = kept;
        }
        value
    }
}
