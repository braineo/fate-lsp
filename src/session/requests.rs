//! Requests Emacs makes on the user's behalf: hover, navigation, rename,
//! formatting, code actions, symbols, inlay hints, completion resolve.
//!
//! Each becomes a `Job`: one LSP request per chosen server, answered to Emacs
//! with a single digested `result` once every server has replied. Editing the
//! buffer cancels the jobs computed for the old text.

use crate::digest::Fit;
use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

use super::Session;
use super::kinds::{self, At, Cx, Next, Row};
use crate::caps::feature;
use crate::digest::{self, Texts};
use crate::server::Pending;
use crate::wire::{Pos, ToEmacs};

pub(super) struct Job {
    id: u64,
    kind: String,
    /// The kind, when it is one of `KINDS`.
    row: Option<&'static Row>,
    pub(super) path: String,
    args: Value,
    waiting: Vec<(usize, i64)>,
    method: String,
    /// What each server was asked, to retry it.
    requests: Vec<(usize, Value)>,
    /// Requests to retry, still in `waiting`, and when.
    retries: Vec<(Instant, usize, i64)>,
    tried: u32,
    /// One entry per server that has answered.
    parts: Vec<(usize, Result<Value, String>)>,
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

/// Requests sent to every provider and merged; the others go to the first
/// provider in the language's server list.
fn merged(kind: &str) -> bool {
    matches!(
        kind,
        "definition"
            | "declaration"
            | "type-definition"
            | "implementation"
            | "references"
            | "code-action"
            | "inlay-hint"
            | "workspace-symbol"
            | "document-highlight"
    )
}

/// Jobs whose answer does not describe the text they were asked about.
fn survives_edits(kind: &str) -> bool {
    matches!(
        kind,
        "command" | "user-command" | "workspace-symbol" | "resolve"
    )
}

fn position(p: (u32, u32)) -> Value {
    json!({"line": p.0, "character": p.1})
}

/// What a server is told about formatting: Emacs's options without the
/// name of the server it chose.
fn format_options(args: &Value) -> Value {
    let mut options = args.clone();
    if let Some(map) = options.as_object_mut() {
        map.remove("server");
    }
    options
}

/// How long to wait before retrying a request a busy server refused, and how often.
const RETRY_DELAY: Duration = Duration::from_millis(500);
const MAX_RETRIES: u32 = 20;

/// ContentModified and ServerCancelled: what the server knows changed while it
/// was computing, as when a project is loaded again. It expects a retry.
fn is_busy(error: &Value) -> bool {
    matches!(error["code"].as_i64(), Some(-32802 | -32801))
}

/// What servers are told of that: the methods of `KINDS`, which are all
/// questions, and of the other jobs that `acts` leaves.
pub fn retried() -> Vec<&'static str> {
    kinds::methods().chain(RETRIED.iter().copied()).collect()
}

const RETRIED: &[&str] = &[
    "codeAction/resolve",
    "completionItem/resolve",
    "textDocument/codeAction",
    "textDocument/declaration",
    "textDocument/definition",
    "textDocument/documentHighlight",
    "textDocument/documentSymbol",
    "textDocument/formatting",
    "textDocument/implementation",
    "textDocument/inlayHint",
    "textDocument/rangeFormatting",
    "textDocument/references",
    "textDocument/semanticTokens/full",
    "textDocument/semanticTokens/range",
    "textDocument/signatureHelp",
    "textDocument/typeDefinition",
    "workspace/symbol",
];

/// Jobs that do something, which may have been done in part.
fn acts(kind: &str) -> bool {
    matches!(kind, "command" | "user-command" | "adapter-command")
}

impl Job {
    pub(super) fn is_about(&self, kind: &str) -> bool {
        self.kind == kind
    }
}

/// The lines `args` ask the semantic tokens of; all of them without any.
fn lines(args: &Value) -> (u32, u32) {
    let line = |n: usize, all: u32| args["lines"][n].as_u64().map_or(all, Fit::fit);
    (line(0, 0), line(1, u32::MAX))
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

    /// Stop the jobs matching `which`; Emacs is told so its callbacks do not leak.
    pub(super) fn cancel_jobs(&mut self, why: &str, which: impl Fn(&Job) -> bool) {
        let (stopped, kept) = std::mem::take(&mut self.jobs)
            .into_iter()
            .partition(|j| which(j));
        self.jobs = kept;
        for job in stopped {
            for (server, request) in job.waiting {
                self.servers[server].cancel(request);
            }
            self.fail(job.id, why);
        }
    }

    pub(super) fn cancel_jobs_for_edit(&mut self, path: &str) {
        self.cancel_jobs("superseded by an edit", |j| {
            j.path == path && !survives_edits(&j.kind)
        });
    }

    #[allow(clippy::too_many_arguments)] // the fields of the `request` message
    pub(super) fn request(
        &mut self,
        id: u64,
        path: String,
        version: i32,
        kind: String,
        start: Option<Pos>,
        end: Option<Pos>,
        mut args: Value,
    ) {
        self.cancel_jobs("superseded", |j| j.kind == kind && j.path == path);
        let Some(doc) = self.docs.get(&path) else {
            return self.fail(id, "this buffer has no language server");
        };
        match kind.as_str() {
            "resolve" => return self.resolve_completion(id, path, &args),
            _ if doc.version != version => return self.fail(id, "superseded by an edit"),
            "execute-action" => return self.execute_action(id, path, &args),
            "run-command" => return self.run_user_command(id, path, &args, start),
            _ => {}
        }
        if let Some(row) = kinds::find(&kind) {
            return self.request_row(row, id, path, start, &args);
        }
        // Formatting is done by one server, and which one is the user's choice.
        let mut formatter = None;
        if matches!(
            kind.as_str(),
            "formatting" | "range-formatting" | "formatters"
        ) {
            let feature = if kind == "formatters" {
                "formatting"
            } else {
                kind.as_str()
            };
            let (language, candidates) = (
                doc.language.clone(),
                self.providers(doc, feature)
                    .iter()
                    .map(|p| p.0)
                    .collect::<Vec<_>>(),
            );
            match self.formatter(
                &path,
                &language,
                &candidates,
                args["server"].as_str(),
                kind == "formatters",
            ) {
                Ok(server) => formatter = server,
                Err(Ok(choice)) => return self.finish(id, choice),
                Err(Err(problem)) => return self.fail(id, problem),
            }
        }
        let doc = &self.docs[&path];
        let Some(feat) = crate::caps::FEATURES
            .iter()
            .find(|f| f.name == kind && f.implemented)
        else {
            return self.fail(id, format!("unknown request `{kind}`"));
        };
        let mut providers = self.providers(doc, feat.name);
        if providers.is_empty() {
            return self.fail(id, format!("no server provides {} here", feat.name));
        }
        if formatter.is_some() {
            providers.retain(|p| Some(p.0) == formatter);
        }
        if !merged(&kind) {
            providers.truncate(1);
        }
        // Emacs asks for the lines it shows. A server that can gives no more
        // than those; what one that cannot has said is kept for the next ones.
        let mut some_lines = false;
        if kind == "semantic-tokens"
            && let (Some(first), Some(last)) = (start, end)
        {
            let (server, _, options) = &providers[0];
            if let Some((from, version, tokens)) = &doc.tokens
                && (from, *version) == (server, doc.version)
            {
                let tokens = digest::tokens_between(tokens, first.0, last.0);
                return self.finish(id, digest::with_legend(tokens, &options["legend"]));
            }
            some_lines = options["range"] == true || options["range"].is_object();
            args = json!({"lines": [first.0, last.0], "some": some_lines});
        }
        let method = if some_lines {
            "textDocument/semanticTokens/range"
        } else if kind == "semantic-tokens" {
            // shortcut: no deltas: they made no answer come sooner.
            "textDocument/semanticTokens/full"
        } else {
            feat.method
        };
        let mut requests = vec![];
        for (server, _, _) in providers {
            let utf8 = self.servers[server].utf8;
            let at = |p: Option<Pos>| position(doc.to_lsp(p.unwrap_or((0, 0)), utf8));
            let range = json!({"start": at(start), "end": at(end.or(start))});
            let mut params = json!({"textDocument": {"uri": doc.uri.as_str()}});
            match kind.as_str() {
                "semantic-tokens" if some_lines => params["range"] = range,
                "document-symbol" | "semantic-tokens" => {}
                "workspace-symbol" => {
                    params = json!({"query": args["query"].as_str().unwrap_or_default()});
                }
                "formatting" => params["options"] = format_options(&args),
                "range-formatting" => {
                    params["options"] = format_options(&args);
                    params["range"] = range;
                }
                "inlay-hint" => params["range"] = range,
                "code-action" => {
                    // ponytail: diagnostics keep the range the server last reported;
                    // they are not shifted by edits made since.
                    let overlapping: Vec<&Value> = [false, true]
                        .iter()
                        .filter_map(|pulled| doc.raw_diagnostics.get(&(server, *pulled)))
                        .flatten()
                        .filter(|d| {
                            let key = |p: &Value| (p["line"].as_u64(), p["character"].as_u64());
                            key(&d["range"]["start"]) <= key(&range["end"])
                                && key(&d["range"]["end"]) >= key(&range["start"])
                        })
                        .collect();
                    let mut context = json!({"diagnostics": overlapping, "triggerKind": 1});
                    if args["only"].is_array() {
                        context["only"] = args["only"].clone();
                    }
                    params["range"] = range;
                    params["context"] = context;
                }
                _ => {
                    params["position"] = at(start);
                    match kind.as_str() {
                        "references" => params["context"] = json!({"includeDeclaration": true}),
                        "signature-help" => {
                            params["context"] = json!({"triggerKind": 1, "isRetrigger": false});
                        }
                        _ => {}
                    }
                }
            }
            requests.push((server, params));
        }
        self.start_job(id, kind, path, args, method, requests);
    }

    fn request_row(
        &mut self,
        row: &'static Row,
        id: u64,
        path: String,
        start: Option<Pos>,
        args: &Value,
    ) {
        let doc = &self.docs[&path];
        let mut providers = self.providers(doc, row.feature);
        if providers.is_empty() {
            return self.fail(id, format!("no server provides {} here", row.feature));
        }
        if !row.merged {
            providers.truncate(1);
        }
        let mut requests = vec![];
        for (server, _, options) in &providers {
            let at = At {
                doc,
                pos: start.unwrap_or((0, 0)),
                utf8: self.servers[*server].utf8,
                options,
            };
            match (row.params)(&at, args) {
                Ok(params) => requests.extend(params.map(|p| (*server, p))),
                Err(problem) => return self.fail(id, problem),
            }
        }
        self.start_row(row, id, path, requests);
    }

    fn start_row(
        &mut self,
        row: &'static Row,
        id: u64,
        path: String,
        requests: Vec<(usize, Value)>,
    ) {
        if requests.is_empty() {
            return self.finish(id, Value::Null); // nobody to ask
        }
        self.start_job(id, row.name, path, Value::Null, row.method, requests);
        self.jobs.last_mut().expect("just started").row = Some(row);
    }

    /// The server that formats `path`, out of `candidates`. `chosen` is the
    /// one Emacs is configured with, if any. `Err(Ok(..))` asks Emacs to let
    /// the user choose; `Err(Err(..))` says why nobody will format.
    /// With `ask`, the choice is offered even when it is already made.
    pub(super) fn formatter(
        &mut self,
        path: &str,
        language: &str,
        candidates: &[usize],
        chosen: Option<&str>,
        ask: bool,
    ) -> Result<Option<usize>, Result<Value, String>> {
        let Some(first) = candidates.first() else {
            return Ok(None);
        }; // reported as "no server provides"
        let names: Vec<&str> = candidates
            .iter()
            .map(|id| self.servers[*id].name.as_str())
            .collect();
        let choice = Err(Ok(
            json!({"choose": {"options": names, "current": chosen, "language": language}}),
        ));
        if ask {
            return choice;
        }
        if let Some(name) = chosen {
            let found = candidates.iter().find(|id| self.servers[**id].name == name);
            return found.map(|id| Some(*id)).ok_or_else(|| Err(format!("the formatter is set to \"{name}\", which does not offer formatting here; the servers that do: {}", names.join(", "))));
        }
        // VS Code's own setting, for projects that are already set up for it.
        // One that names something else (Prettier is not a language server) is ignored.
        let tree = self.settings_tree(*first, Some(path));
        let block = &tree[format!("[{language}]")]["editor"]["defaultFormatter"];
        if let Some(extension) = block
            .as_str()
            .or(tree["editor"]["defaultFormatter"].as_str())
            && let Some(id) = candidates
                .iter()
                .find(|id| self.servers[**id].config.vscode_extension.as_deref() == Some(extension))
        {
            return Ok(Some(*id));
        }
        if candidates.len() == 1 {
            Ok(Some(*first))
        } else {
            choice
        }
    }

    fn start_job(
        &mut self,
        id: u64,
        kind: impl Into<String>,
        path: String,
        args: Value,
        method: &str,
        requests: Vec<(usize, Value)>,
    ) {
        let waiting = requests
            .iter()
            .map(|(server, params)| {
                (
                    *server,
                    self.servers[*server].request(method, params.clone(), Pending::Job { id }),
                )
            })
            .collect();
        self.jobs.push(Job {
            id,
            kind: kind.into(),
            row: None,
            path,
            args,
            waiting,
            method: method.to_string(),
            requests,
            retries: vec![],
            tried: 0,
            parts: vec![],
        });
    }

    pub(super) fn job_response(&mut self, server: usize, request: i64, id: u64, message: &Value) {
        let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) else {
            return;
        };
        let error = &message["error"];
        // The text is the same, as an edit would have ended the job.
        if is_busy(error) && !acts(&job.kind) && job.tried < MAX_RETRIES {
            job.tried += 1;
            job.retries
                .push((Instant::now() + RETRY_DELAY, server, request));
            return;
        }
        job.waiting.retain(|w| *w != (server, request));
        let part = if error.is_null() {
            Ok(message["result"].clone())
        } else {
            let text = error["message"]
                .as_str()
                .unwrap_or("request failed")
                .to_string();
            self.servers[server].log(format!("{} failed: {text}", job.kind));
            Err(text)
        };
        job.parts.push((server, part));
        self.finish_job_if_done(id);
    }

    /// When the next request is retried.
    pub(super) fn retry_due(&self) -> Option<Instant> {
        self.jobs
            .iter()
            .flat_map(|j| j.retries.iter().map(|(at, ..)| *at))
            .min()
    }

    pub(super) fn send_retries(&mut self, now: Instant) {
        for job in &mut self.jobs {
            for (_, server, old) in job.retries.extract_if(.., |(at, ..)| *at <= now) {
                let asked = job.requests.iter().find(|(s, _)| *s == server);
                let slot = job.waiting.iter_mut().find(|w| **w == (server, old));
                // Not if the server has died since.
                if let (Some((_, params)), Some(slot)) = (asked, slot) {
                    let pending = Pending::Job { id: job.id };
                    slot.1 = self.servers[server].request(&job.method, params.clone(), pending);
                }
            }
        }
    }

    /// A server died: its outstanding answers will never come.
    pub(super) fn jobs_lost_server(&mut self, server: usize) {
        let ids: Vec<u64> = self
            .jobs
            .iter()
            .filter(|j| j.waiting.iter().any(|(s, _)| *s == server))
            .map(|j| j.id)
            .collect();
        for id in ids {
            let job = self
                .jobs
                .iter_mut()
                .find(|j| j.id == id)
                .expect("listed above");
            job.waiting.retain(|(s, _)| *s != server);
            job.parts
                .push((server, Err("the server exited".to_string())));
            self.finish_job_if_done(id);
        }
    }

    fn finish_job_if_done(&mut self, id: u64) {
        let Some(index) = self
            .jobs
            .iter()
            .position(|j| j.id == id && j.waiting.is_empty())
        else {
            return;
        };
        let mut job = self.jobs.remove(index);
        if let Some(doc) = self.docs.get(&job.path) {
            // Merge in the order the language lists its servers, not arrival order.
            job.parts
                .sort_by_key(|(server, _)| doc.servers.iter().position(|s| s == server));
        }
        let mut errors = vec![];
        // (server, result, server uses UTF-8 positions)
        let mut parts: Vec<(usize, Value, bool)> = vec![];
        for (server, part) in job.parts {
            match part {
                Ok(value) if !value.is_null() => {
                    parts.push((server, value, self.servers[server].utf8));
                }
                Ok(_) => {}
                Err(e) => errors.push(e),
            }
        }
        if parts.is_empty() && !errors.is_empty() {
            return self.fail(id, errors.remove(0));
        }
        if let Some(row) = job.row {
            let cx = Cx {
                texts: Texts::new(&self.docs),
                path: &job.path,
            };
            return match ((row.digest)(cx, &parts), row.then) {
                (Ok(Next::Done(value)), _) => self.finish(id, value),
                (Ok(Next::Ask(questions)), Some(then)) => {
                    let server = parts.first().map_or(0, |part| part.0);
                    let requests = questions.into_iter().map(|q| (server, q)).collect();
                    self.start_row(then, id, job.path, requests);
                }
                (Ok(Next::Ask(_)), None) => unreachable!("{} has no THEN", row.name),
                (Err(problem), _) => self.fail(id, problem),
            };
        }
        let pairs: Vec<(Value, bool)> = parts
            .iter()
            .map(|(_, value, utf8)| (value.clone(), *utf8))
            .collect();
        let first = parts.first();
        let mut texts = Texts::new(&self.docs);
        let value = match job.kind.as_str() {
            "signature-help" => first.map_or(Value::Null, |(_, v, _)| digest::signature(v)),
            "definition" | "declaration" | "type-definition" | "implementation" => {
                digest::locations(&mut texts, &pairs)
            }
            "references" => {
                let mut places = digest::locations(&mut texts, &pairs);
                // Servers send the files in any order, and not the same each time.
                if let Some(places) = places.as_array_mut() {
                    places.sort_by_cached_key(|p| {
                        let path = p["path"].as_str().unwrap_or("").to_string();
                        let at = (p["line"].as_u64(), p["col"].as_u64());
                        (path != job.path, path, at)
                    });
                }
                places
            }
            "document-symbol" => match (first, self.docs.get(&job.path)) {
                (Some((_, v, utf8)), Some(doc)) => digest::symbols(doc, v, *utf8),
                _ => json!([]),
            },
            "workspace-symbol" => {
                let mut out = vec![];
                for (_, result, utf8) in &parts {
                    for symbol in result.as_array().into_iter().flatten() {
                        let Some(path) = digest::path_of(&symbol["location"]["uri"]) else {
                            continue;
                        };
                        let mut place =
                            texts.place(&path, &symbol["location"]["range"]["start"], *utf8);
                        place["name"] = symbol["name"].clone();
                        place["container"] = symbol["containerName"].clone();
                        out.push(place);
                    }
                }
                Value::Array(out)
            }
            "document-highlight" => {
                let mut seen = std::collections::HashSet::new();
                let mut out = vec![];
                if let Some(doc) = self.docs.get(&job.path) {
                    for (_, result, utf8) in &parts {
                        for h in result.as_array().into_iter().flatten() {
                            let at = |p: &Value| {
                                doc.from_lsp(
                                    p["line"].as_u64().unwrap_or(0).fit(),
                                    p["character"].as_u64().unwrap_or(0).fit(),
                                    *utf8,
                                )
                            };
                            let (start, end) = (at(&h["range"]["start"]), at(&h["range"]["end"]));
                            if seen.insert((start, end)) {
                                out.push(json!({"start": start, "end": end, "kind": h["kind"].as_u64().unwrap_or(1)}));
                            }
                        }
                    }
                }
                Value::Array(out)
            }
            "inlay-hint" => self
                .docs
                .get(&job.path)
                .map_or(json!([]), |doc| digest::inlay_hints(doc, &pairs)),
            "semantic-tokens" => match (first, self.docs.get(&job.path)) {
                (Some((server, result, utf8)), Some(doc)) => {
                    // The numbers in the answer index the names the server gave at start.
                    let legend = self
                        .providers(doc, "semantic-tokens")
                        .into_iter()
                        .find(|(id, _, _)| id == server)
                        .map_or(Value::Null, |(_, _, options)| options["legend"].clone());
                    let tokens = digest::semantic_tokens(doc, result, *utf8);
                    let (first, last) = lines(&job.args);
                    let shown = digest::tokens_between(&tokens, first, last);
                    let value = digest::with_legend(shown, &legend);
                    // Nothing at all is what a server still loading says.
                    if job.args["some"] == false && !tokens.is_empty() {
                        let (server, version) = (*server, doc.version);
                        if let Some(doc) = self.docs.get_mut(&job.path) {
                            doc.tokens = Some((server, version, tokens));
                        }
                    }
                    return self.finish(id, value);
                }
                _ => Value::Null,
            },
            "formatting" | "range-formatting" => match first {
                Some((_, edits, utf8)) => {
                    json!({"changes": [{"path": job.path, "edits": digest::text_edits(&mut texts, &job.path, edits, *utf8)}]})
                }
                None => Value::Null,
            },
            "code-action" => {
                let actions: Vec<(usize, Value)> = parts
                    .iter()
                    .flat_map(|(server, result, _)| {
                        result
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|a| (*server, a.clone()))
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
                if job.args["peek"] != true {
                    self.actions = actions;
                }
                listed
            }
            "action-resolve" => {
                let server = job.args["server"].as_u64().unwrap_or(0).fit();
                let action = first.map_or(job.args["action"].clone(), |(_, v, _)| v.clone());
                return self.apply_action(id, job.path, server, &action);
            }
            "command" => json!(true),
            "user-command" => {
                if let Some(text) = first
                    .and_then(|(_, v, _)| v.as_str())
                    .filter(|t| !t.trim().is_empty())
                {
                    self.send(ToEmacs::ShowText {
                        title: job.args["title"].as_str().unwrap_or("command").to_string(),
                        text: text.to_string(),
                        language: "",
                    });
                }
                json!(true)
            }
            "adapter-command" => {
                let server: usize = job.args["server"].as_u64().unwrap_or(0).fit();
                let value = first.map_or(Value::Null, |(_, v, _)| v.clone());
                let effects = self.servers[server]
                    .adapter
                    .result(job.args["command"].as_str().unwrap_or_default(), &value);
                self.effects(server, effects);
                json!(true)
            }
            "resolve" => {
                let item = first.map_or(job.args["item"].clone(), |(_, v, _)| v.clone());
                let utf8 = job.args["utf8"] == true;
                json!({
                    "doc": digest::markup(&item["documentation"]),
                    "detail": item["detail"],
                    "edits": digest::text_edits(&mut texts, &job.path, &item["additionalTextEdits"], utf8),
                })
            }
            other => return self.fail(id, format!("unknown request `{other}`")),
        };
        self.finish(id, value);
    }

    // ---- completion resolve

    fn resolve_completion(&mut self, id: u64, path: String, args: &Value) {
        let label = args["label"].as_str().unwrap_or_default();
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
        let args = json!({"item": item, "utf8": self.servers[server].utf8});
        let resolves = self.servers[server]
            .caps
            .provides(feature(crate::caps::COMPLETION), "", "")
            .is_some_and(|(_, o)| o["resolveProvider"] == true);
        let requests = if resolves && self.servers[server].state == crate::server::State::Ready {
            vec![(server, item)]
        } else {
            vec![]
        };
        self.start_job(
            id,
            "resolve",
            path,
            args,
            "completionItem/resolve",
            requests,
        );
        self.finish_job_if_done(id);
    }

    // ---- code actions: resolve, then edit, then command

    fn execute_action(&mut self, id: u64, path: String, args: &Value) {
        let Some((server, action)) = args["index"]
            .as_u64()
            .and_then(|i| self.actions.get(Fit::<usize>::fit(i)))
            .cloned()
        else {
            return self.fail(id, "no such code action");
        };
        let lazy = action["edit"].is_null() && !action["command"].is_string();
        let resolves = self.servers[server]
            .caps
            .provides(feature("code-action"), "", "")
            .is_some_and(|(_, o)| o["resolveProvider"] == true);
        if lazy && resolves {
            let args = json!({"server": server, "action": action});
            self.start_job(
                id,
                "action-resolve",
                path,
                args,
                "codeAction/resolve",
                vec![(server, action)],
            );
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
    fn run_user_command(&mut self, id: u64, path: String, args: &Value, start: Option<Pos>) {
        use crate::config::Arguments;
        let doc = &self.docs[&path];
        let name = args["command"].as_str().unwrap_or_default();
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
        let utf8 = self.servers[server].utf8;
        let target = crate::adapter::Target {
            uri: doc.uri.as_str(),
            start: position(doc.to_lsp(start.unwrap_or((0, 0)), utf8)),
        };
        if let Some((method, params)) = self.servers[server].adapter.run(name, &target) {
            return self.start_job(
                id,
                "adapter-command",
                path,
                json!({"server": server, "command": name}),
                method,
                vec![(server, params)],
            );
        }
        let shape = self.servers[server]
            .config
            .commands
            .get(name)
            .map_or_default(|c| c.arguments);
        let arguments = match shape {
            Arguments::None => json!([]),
            Arguments::Uri => json!([doc.uri.as_str()]),
            Arguments::Path => json!([doc.path]),
            Arguments::Document => json!([{"uri": doc.uri.as_str(), "version": doc.version}]),
            Arguments::TextDocument => json!([{"textDocument": {"uri": doc.uri.as_str()}}]),
        };
        // Run by the user, so text it answers with is for the user to read.
        self.start_job(
            id,
            "user-command",
            path,
            json!({"title": info.title}),
            "workspace/executeCommand",
            vec![(server, json!({"command": name, "arguments": arguments}))],
        );
    }

    fn run_command(&mut self, id: u64, path: String, server: usize, command: &Value) {
        if command.is_null() {
            return self.finish(id, json!(true));
        }
        let params = json!({"command": command["command"], "arguments": command["arguments"]});
        self.start_job(
            id,
            "command",
            path,
            Value::Null,
            "workspace/executeCommand",
            vec![(server, params)],
        );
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
