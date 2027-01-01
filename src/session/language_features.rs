//! The requests fate-lsp sends for the user: the method, params and result of
//! each. What holds for all of them is in `requests`.

use std::collections::HashSet;

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::caps::{self, Feature};
use crate::document::Document;
use crate::results::{self, Fit, Response, Texts};
use crate::wire::Pos;

/// A request, as Emacs names it: `kind` and `args` of its `request` message.
/// Skipped variants and fields are not for Emacs to say.
#[derive(Deserialize, Debug)]
#[serde(tag = "kind", content = "args", rename_all = "kebab-case")]
pub(super) enum Request {
    Hover,
    SignatureHelp,
    Definition,
    Declaration,
    TypeDefinition,
    Implementation,
    References,
    DocumentHighlight,
    DocumentSymbol,
    WorkspaceSymbol {
        query: String,
    },
    InlayHint,
    SemanticTokens,
    CodeAction(Option<CodeActionArgs>),
    #[serde(rename = "execute-action")]
    CodeActionResolve {
        /// In the code actions last listed.
        index: usize,
        #[serde(skip)]
        server: usize,
        #[serde(skip)]
        action: Value,
    },
    Formatting(FormattingArgs),
    RangeFormatting(FormattingArgs),
    PrepareRename,
    Rename {
        name: String,
    },
    #[serde(skip)]
    PrepareCallHierarchy {
        /// Which calls are asked for next: incoming, or else outgoing.
        incoming: bool,
    },
    IncomingCalls,
    OutgoingCalls,
    #[serde(skip)]
    PrepareTypeHierarchy {
        /// Which types are asked for next: those above, or else those below.
        supertypes: bool,
    },
    Supertypes,
    Subtypes,
    /// Those of the document; those in the range have their command.
    CodeLens,
    #[serde(skip)]
    CodeLensResolve {
        /// Which of the document's lenses, for each of the params.
        indices: Vec<usize>,
    },
    RunCodeLens {
        index: usize,
        /// What it says, to be sure it is the one meant.
        title: String,
    },
    FoldingRange,
    SelectionRange,
    /// Follow the link at a position.
    DocumentLink,
    #[serde(skip)]
    DocumentLinkResolve {
        server: usize,
    },
    OnTypeFormatting {
        character: String,
        #[serde(flatten)]
        options: Map<String, Value>,
    },
    WillSaveWaitUntil,
    WillRenameFiles {
        to: String,
    },
    CompletionItemResolve {
        label: String,
        #[serde(skip)]
        server: usize,
        #[serde(skip)]
        item: Value,
    },
    ExecuteCommand {
        command: String,
        /// Of a command the user ran: the text it answers with is shown.
        #[serde(skip)]
        title: Option<String>,
    },
    /// A server's own request, which its adapter knows.
    #[serde(skip)]
    Custom {
        method: &'static str,
        server: usize,
        command: String,
    },
}

#[derive(Deserialize, Debug, Default)]
pub(super) struct CodeActionArgs {
    only: Option<Vec<String>>,
    /// Asked for by Emacs to know whether there are any, not by the user.
    #[serde(default)]
    pub automatic: bool,
}

#[derive(Deserialize, Debug)]
pub(super) struct FormattingArgs {
    /// The server Emacs is configured to format with.
    pub server: Option<String>,
    /// Let the user choose the server, even if one is configured.
    #[serde(default)]
    pub choose: bool,
    #[serde(flatten)]
    options: Map<String, Value>,
}

const SEMANTIC_TOKENS_RANGE: &str = "textDocument/semanticTokens/range";

impl Request {
    /// What a server must provide. None: the
    /// server is known already.
    pub fn feature(&self) -> Option<Feature> {
        Some(match self {
            Request::Hover => Feature::Hover,
            Request::SignatureHelp => Feature::SignatureHelp,
            Request::Definition => Feature::Definition,
            Request::Declaration => Feature::Declaration,
            Request::TypeDefinition => Feature::TypeDefinition,
            Request::Implementation => Feature::Implementation,
            Request::References => Feature::References,
            Request::DocumentHighlight => Feature::DocumentHighlight,
            Request::DocumentSymbol => Feature::DocumentSymbol,
            Request::WorkspaceSymbol { .. } => Feature::WorkspaceSymbol,
            Request::InlayHint => Feature::InlayHint,
            Request::SemanticTokens => Feature::SemanticTokens,
            Request::CodeAction(_) => Feature::CodeAction,
            Request::Formatting(_) => Feature::Formatting,
            Request::RangeFormatting(_) => Feature::RangeFormatting,
            Request::PrepareRename | Request::Rename { .. } => Feature::Rename,
            Request::PrepareCallHierarchy { .. } => Feature::CallHierarchy,
            Request::PrepareTypeHierarchy { .. } => Feature::TypeHierarchy,
            Request::CodeLens => Feature::CodeLens,
            Request::FoldingRange => Feature::FoldingRange,
            Request::SelectionRange => Feature::SelectionRange,
            Request::DocumentLink => Feature::DocumentLink,
            Request::OnTypeFormatting { .. } => Feature::OnTypeFormatting,
            Request::WillSaveWaitUntil => Feature::WillSaveWaitUntil,
            Request::WillRenameFiles { .. } => Feature::WillRenameFiles,
            Request::IncomingCalls
            | Request::OutgoingCalls
            | Request::Supertypes
            | Request::Subtypes
            | Request::CodeLensResolve { .. }
            | Request::RunCodeLens { .. }
            | Request::DocumentLinkResolve { .. }
            | Request::CodeActionResolve { .. }
            | Request::CompletionItemResolve { .. }
            | Request::ExecuteCommand { .. }
            | Request::Custom { .. } => return None,
        })
    }

    /// `options` are the server's for the feature. `range` is what Emacs asks
    /// about, if not about all of the document.
    pub fn method(&self, options: &Value, range: Option<(Pos, Pos)>) -> &'static str {
        match self {
            Request::SemanticTokens if range.is_some() && gives_ranges(options) => {
                SEMANTIC_TOKENS_RANGE
            }
            // shortcut: no deltas: they made no answer come sooner.
            Request::SemanticTokens => "textDocument/semanticTokens/full",
            Request::PrepareRename => "textDocument/prepareRename",
            Request::IncomingCalls => "callHierarchy/incomingCalls",
            Request::OutgoingCalls => "callHierarchy/outgoingCalls",
            Request::Supertypes => "typeHierarchy/supertypes",
            Request::Subtypes => "typeHierarchy/subtypes",
            Request::CodeLensResolve { .. } => "codeLens/resolve",
            Request::DocumentLinkResolve { .. } => "documentLink/resolve",
            Request::CodeActionResolve { .. } => "codeAction/resolve",
            Request::CompletionItemResolve { .. } => "completionItem/resolve",
            // A lens that is run is a command of the server.
            Request::ExecuteCommand { .. } | Request::RunCodeLens { .. } => {
                "workspace/executeCommand"
            }
            Request::Custom { method, .. } => method,
            _ => self.feature().expect("the others have one").method(),
        }
    }

    /// Sent to every provider; the others go to the first one in the
    /// language's server list.
    pub fn is_for_all_providers(&self) -> bool {
        matches!(
            self,
            Request::Hover
                | Request::Definition
                | Request::Declaration
                | Request::TypeDefinition
                | Request::Implementation
                | Request::References
                | Request::CodeAction(_)
                | Request::InlayHint
                | Request::WorkspaceSymbol { .. }
                | Request::DocumentHighlight
                | Request::CodeLens
                | Request::FoldingRange
                | Request::DocumentLink
                | Request::WillSaveWaitUntil
                | Request::WillRenameFiles { .. }
        )
    }

    /// The result does not describe the text, so edits do not outdate it.
    pub fn survives_edits(&self) -> bool {
        matches!(
            self,
            Request::ExecuteCommand { .. }
                | Request::WorkspaceSymbol { .. }
                | Request::CompletionItemResolve { .. }
        )
    }

    /// It does something, which may have been done in part when it fails.
    pub fn has_effects(&self) -> bool {
        matches!(
            self,
            Request::ExecuteCommand { .. } | Request::Custom { .. }
        )
    }

    /// The params for one server. None: there is no need to ask it.
    pub fn params(&self, to: &Recipient) -> Option<Value> {
        let document = json!({"uri": to.doc.uri.as_str()});
        let at_position = || json!({"textDocument": document, "position": to.start()});
        Some(match self {
            Request::Hover
            | Request::Definition
            | Request::Declaration
            | Request::TypeDefinition
            | Request::Implementation
            | Request::DocumentHighlight
            | Request::PrepareCallHierarchy { .. }
            | Request::PrepareTypeHierarchy { .. } => at_position(),
            Request::PrepareRename => {
                // Without it the server has no opinion: go ahead.
                return (to.options["prepareProvider"] == true).then(at_position);
            }
            Request::Rename { name } => with(at_position(), "newName", json!(name)),
            Request::References => with(
                at_position(),
                "context",
                json!({"includeDeclaration": true}),
            ),
            Request::SignatureHelp => with(
                at_position(),
                "context",
                json!({"triggerKind": 1, "isRetrigger": false}),
            ),
            Request::DocumentSymbol
            | Request::CodeLens
            | Request::FoldingRange
            | Request::DocumentLink => json!({"textDocument": document}),
            Request::SelectionRange => {
                json!({"textDocument": document, "positions": [to.start()]})
            }
            Request::OnTypeFormatting { character, options } => {
                let params = with(at_position(), "ch", json!(character));
                with(params, "options", json!(options))
            }
            // Reason 1: the user saves, not a timer.
            Request::WillSaveWaitUntil => json!({"textDocument": document, "reason": 1}),
            Request::WillRenameFiles { to: new } => {
                let wanted = caps::operation_matches(to.options, &to.doc.path, false);
                return wanted
                    .then(|| super::text_document_sync::renamed(&to.doc.path, new))
                    .flatten();
            }
            Request::WorkspaceSymbol { query } => json!({"query": query}),
            Request::InlayHint => json!({"textDocument": document, "range": to.range()}),
            Request::SemanticTokens => {
                let params = json!({"textDocument": document});
                if self.method(to.options, to.range) == SEMANTIC_TOKENS_RANGE {
                    with(params, "range", to.range())
                } else {
                    params
                }
            }
            Request::Formatting(args) => {
                json!({"textDocument": document, "options": args.options})
            }
            Request::RangeFormatting(args) => {
                json!({"textDocument": document, "options": args.options, "range": to.range()})
            }
            Request::CodeAction(args) => {
                json!({"textDocument": document, "range": to.range(), "context": to.code_action_context(args.as_ref())})
            }
            // What they are about comes from the server.
            Request::IncomingCalls
            | Request::OutgoingCalls
            | Request::Supertypes
            | Request::Subtypes
            | Request::CodeLensResolve { .. }
            | Request::RunCodeLens { .. }
            | Request::DocumentLinkResolve { .. }
            | Request::CodeActionResolve { .. }
            | Request::CompletionItemResolve { .. }
            | Request::ExecuteCommand { .. }
            | Request::Custom { .. } => return None,
        })
    }
}

fn with(mut params: Value, key: &str, value: Value) -> Value {
    params[key] = value;
    params
}

/// Whether a server gives the semantic tokens of a few lines.
pub(super) fn gives_ranges(options: &Value) -> bool {
    options["range"] == true || options["range"].is_object()
}

/// What servers are told is sent again when they are busy: every method but
/// those of requests with effects, and those `requests` does not send.
pub fn retried_methods() -> Vec<&'static str> {
    use Feature::{Completion, Diagnostics, SemanticTokens};
    Feature::ALL
        .iter()
        .filter(|f| !matches!(f, Completion | Diagnostics | SemanticTokens))
        .map(|f| f.method())
        .chain([
            "callHierarchy/incomingCalls",
            "callHierarchy/outgoingCalls",
            "codeAction/resolve",
            "codeLens/resolve",
            "documentLink/resolve",
            "typeHierarchy/subtypes",
            "typeHierarchy/supertypes",
            "completionItem/resolve",
            "textDocument/prepareRename",
            "textDocument/semanticTokens/full",
            SEMANTIC_TOKENS_RANGE,
        ])
        .collect()
}

/// A server about to be sent a request, and what the request is about.
pub(super) struct Recipient<'a> {
    pub server: usize,
    pub utf8: bool,
    /// Its options for the feature.
    pub options: &'a Value,
    pub doc: &'a Document,
    pub start: Pos,
    pub range: Option<(Pos, Pos)>,
}

impl Recipient<'_> {
    fn position(&self, at: Pos) -> Value {
        let (line, character) = self.doc.to_lsp(at, self.utf8);
        json!({"line": line, "character": character})
    }

    pub fn start(&self) -> Value {
        self.position(self.start)
    }

    /// An empty one where Emacs gives no end.
    fn range(&self) -> Value {
        let end = self.range.map_or(self.start, |(_, end)| end);
        json!({"start": self.start(), "end": self.position(end)})
    }

    fn code_action_context(&self, args: Option<&CodeActionArgs>) -> Value {
        // ponytail: diagnostics keep the range the server last reported;
        // they are not shifted by edits made since.
        let range = self.range();
        let key = |p: &Value| (p["line"].as_u64(), p["character"].as_u64());
        let overlapping: Vec<&Value> = [false, true]
            .iter()
            .filter_map(|pulled| self.doc.raw_diagnostics.get(&(self.server, *pulled)))
            .flatten()
            .filter(|d| {
                key(&d["range"]["start"]) <= key(&range["end"])
                    && key(&d["range"]["end"]) >= key(&range["start"])
            })
            .collect();
        let automatic = args.is_some_and(|args| args.automatic);
        let trigger = if automatic { 2 } else { 1 };
        let context = json!({"diagnostics": overlapping, "triggerKind": trigger});
        match args.and_then(|args| args.only.as_ref()) {
            Some(only) => with(context, "only", json!(only)),
            None => context,
        }
    }
}

// ---- results, as Emacs gets them. The responses are in the order of the
// language's server list, without those that are null.

pub(super) fn hover(responses: &[Response]) -> Value {
    let text: Vec<String> = responses
        .iter()
        .map(|r| results::markup(&r.result["contents"]))
        .filter(|s| !s.trim().is_empty())
        .collect();
    json!((!text.is_empty()).then(|| text.join("\n\n---\n\n")))
}

pub(super) fn references(texts: &mut Texts, path: &str, responses: &[Response]) -> Value {
    let mut places = results::locations(texts, responses);
    // Servers send the files in any order, and not the same each time.
    if let Some(places) = places.as_array_mut() {
        places.sort_by_cached_key(|p| {
            let file = p["path"].as_str().unwrap_or("").to_string();
            let at = (p["line"].as_u64(), p["col"].as_u64());
            (file != path, file, at)
        });
    }
    places
}

pub(super) fn document_highlight(doc: &Document, responses: &[Response]) -> Value {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for response in responses {
        for h in response.items() {
            let at = |p: &Value| {
                doc.from_lsp(
                    p["line"].as_u64().unwrap_or(0).fit(),
                    p["character"].as_u64().unwrap_or(0).fit(),
                    response.utf8,
                )
            };
            let (start, end) = (at(&h["range"]["start"]), at(&h["range"]["end"]));
            if seen.insert((start, end)) {
                out.push(
                    json!({"start": start, "end": end, "kind": h["kind"].as_u64().unwrap_or(1)}),
                );
            }
        }
    }
    Value::Array(out)
}

pub(super) fn workspace_symbol(texts: &mut Texts, responses: &[Response]) -> Value {
    let mut out = vec![];
    for response in responses {
        for symbol in response.items() {
            let Some(path) = results::path_of(&symbol["location"]["uri"]) else {
                continue;
            };
            let start = &symbol["location"]["range"]["start"];
            let mut place = texts.place(&path, start, response.utf8);
            place["name"] = symbol["name"].clone();
            place["container"] = symbol["containerName"].clone();
            out.push(place);
        }
    }
    Value::Array(out)
}

pub(super) fn formatting(texts: &mut Texts, path: &str, responses: &[Response]) -> Value {
    responses.first().map_or(Value::Null, |r| {
        json!({"changes": [{"path": path, "edits": results::text_edits(texts, path, &r.result, r.utf8)}]})
    })
}

pub(super) fn prepare_rename(
    texts: &mut Texts,
    path: &str,
    responses: &[Response],
) -> Result<Value, String> {
    let Response { result, utf8, .. } = responses.first().ok_or("this cannot be renamed")?;
    let range = if result["range"].is_object() {
        &result["range"]
    } else {
        result
    };
    if !range["start"].is_object() {
        return Ok(Value::Null); // {defaultBehavior: true}
    }
    let mut at = |p: &Value| texts.pos(path, p, *utf8).0;
    Ok(
        json!({"start": at(&range["start"]), "end": at(&range["end"]), "placeholder": result["placeholder"]}),
    )
}

pub(super) fn rename(texts: &mut Texts, responses: &[Response]) -> Result<Value, String> {
    let Some(Response { result, utf8, .. }) = responses.first() else {
        return Ok(Value::Null);
    };
    texts.check_current(result)?;
    Ok(results::workspace_edit(texts, result, *utf8))
}

/// The first server that has edits is taken: those of another are for the
/// text without them.
// shortcut: so the edits of a second server are not made; ask again after
// the first ones, as VS Code does, if two servers ever have some.
pub(super) fn will_save(texts: &mut Texts, path: &str, responses: &[Response]) -> Value {
    responses
        .iter()
        .find(|r| r.items().next().is_some())
        .map_or(Value::Null, |r| {
            formatting(texts, path, std::slice::from_ref(r))
        })
}

/// What a rename of a file changes in others, of the first server that knows.
pub(super) fn will_rename(texts: &mut Texts, responses: &[Response]) -> Result<Value, String> {
    for r in responses {
        texts.check_current(&r.result)?;
        let edit = results::workspace_edit(texts, &r.result, r.utf8);
        if edit["changes"].as_array().is_some_and(|c| !c.is_empty()) {
            return Ok(edit);
        }
    }
    Ok(Value::Null)
}

/// FoldingRange[] as [[first line, last line]], each once.
pub(super) fn folding_ranges(responses: &[Response]) -> Value {
    let mut ranges: Vec<(u64, u64)> = responses
        .iter()
        .flat_map(Response::items)
        .filter_map(|r| Some((r["startLine"].as_u64()?, r["endLine"].as_u64()?)))
        .filter(|(start, end)| start < end)
        .collect();
    ranges.sort_unstable();
    ranges.dedup();
    json!(ranges)
}

/// The ranges around a position as [[start, end]], from the innermost out.
pub(super) fn selection_ranges(doc: &Document, response: &Response) -> Value {
    let at = |p: &Value| {
        let number = |key: &str| p[key].as_u64().unwrap_or(0).fit();
        doc.from_lsp(number("line"), number("character"), response.utf8)
    };
    let mut out = vec![];
    let mut next = &response.result[0];
    while next["range"].is_object() {
        let range = (at(&next["range"]["start"]), at(&next["range"]["end"]));
        if out.last() != Some(&range) {
            out.push(range);
        }
        next = &next["parent"];
    }
    json!(out)
}

/// The link at `position`, which is in the server's own columns.
pub(super) fn link_at(response: &Response, position: (u32, u32)) -> Option<&Value> {
    let key = |p: &Value| (p["line"].as_u64(), p["character"].as_u64());
    let position = (Some(position.0.into()), Some(position.1.into()));
    response.items().find(|link| {
        key(&link["range"]["start"]) <= position && position <= key(&link["range"]["end"])
    })
}

/// Of `TypeHierarchyItem[]`: where each type is, in the shape of `calls`.
pub(super) fn types(texts: &mut Texts, responses: &[Response]) -> Value {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for response in responses {
        for item in response.items() {
            let Some(path) = results::path_of(&item["uri"]) else {
                continue;
            };
            let mut place = texts.place(&path, &item["selectionRange"]["start"], response.utf8);
            let at = (place["line"].as_u64(), place["col"].as_u64());
            if seen.insert((path, at)) {
                place["def"] = json!(at);
                place["name"] = item["name"].clone();
                out.push(place);
            }
        }
    }
    Value::Array(out)
}

/// Of `CallHierarchyIncomingCall[]`, or else `CallHierarchyOutgoingCall[]`.
pub(super) fn calls(texts: &mut Texts, responses: &[Response], incoming: bool) -> Value {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for response in responses {
        for call in response.items() {
            // A caller is shown where it calls; what is called, where it is defined.
            let item = &call[if incoming { "from" } else { "to" }];
            let Some(path) = results::path_of(&item["uri"]) else {
                continue;
            };
            let name = std::slice::from_ref(&item["selectionRange"]);
            let sites = call["fromRanges"]
                .as_array()
                .filter(|ranges| incoming && !ranges.is_empty())
                .map_or(name, Vec::as_slice);
            // Where its name is: asking there gives its own calls.
            let (def, _) = texts.pos(&path, &name[0]["start"], response.utf8);
            for range in sites {
                let mut place = texts.place(&path, &range["start"], response.utf8);
                let at = (place["line"].as_u64(), place["col"].as_u64());
                if seen.insert((path.clone(), at)) {
                    place["def"] = json!(def);
                    place["name"] = item["name"].clone();
                    out.push(place);
                }
            }
        }
    }
    Value::Array(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(kind: &str, args: Value) -> Result<Request, String> {
        Request::deserialize(json!({"kind": kind, "args": args})).map_err(|e| e.to_string())
    }

    #[test]
    fn every_feature_has_a_request() {
        let args = json!({"query": "", "name": "", "tabSize": 2, "character": "}", "to": "/b"});
        for feature in Feature::ALL {
            let request = match feature {
                Feature::Completion | Feature::Diagnostics => continue, // not asked for by Emacs as such
                Feature::CallHierarchy => Request::PrepareCallHierarchy { incoming: true },
                Feature::TypeHierarchy => Request::PrepareTypeHierarchy { supertypes: true },
                _ => request(feature.name(), Value::Null)
                    .or_else(|_| request(feature.name(), args.clone()))
                    .unwrap(),
            };
            assert_eq!(request.feature(), Some(*feature));
            let method = request.method(&Value::Null, None);
            assert!(retried_methods().contains(&method), "{method}");
        }
    }

    #[test]
    fn what_emacs_cannot_ask_for() {
        assert_eq!(
            request("rename", json!({})).unwrap_err(),
            "missing field `name`"
        );
        for kind in ["custom", "prepare-call-hierarchy", "nope"] {
            let error = request(kind, json!({"incoming": true})).unwrap_err();
            assert!(error.starts_with("unknown variant"), "{error}");
        }
    }
}
