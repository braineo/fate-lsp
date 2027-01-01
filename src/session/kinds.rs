//! The requests Emacs can make, one type each: what is asked of which
//! servers, and what their answers become for Emacs.
//!
//! On trial: hover, rename and calls are here, the other kinds are still in
//! the matches of `requests`.

use std::collections::HashSet;

use serde::Deserialize;
use serde::de::{DeserializeOwned, IgnoredAny};
use serde_json::{Value, json};

use crate::digest::{self, Texts};
use crate::document::Document;
use crate::wire::Pos;

pub(super) trait Request {
    /// What Emacs calls it.
    const NAME: &'static str;
    /// The feature in `caps::FEATURES` that a server must provide.
    const FEATURE: &'static str;
    const METHOD: &'static str;
    /// Asked of every provider; otherwise of the first in the language's list.
    const MERGED: bool = false;
    /// What is asked next of the server that answered, for `Next::Ask`.
    const THEN: Option<&'static Row> = None;
    /// What Emacs says beside the position.
    type Args: DeserializeOwned;

    /// What a server is sent. None: there is no need to ask it.
    fn params(at: &At, _args: Self::Args) -> Option<Value> {
        Some(at.position())
    }

    /// What Emacs gets for the answers, which are in the order of the
    /// language's list and not null. An error is for the user to read.
    fn digest(cx: Cx, parts: &[Part]) -> Result<Next, String>;
}

/// Where Emacs asks, for one server.
pub(super) struct At<'a> {
    pub doc: &'a Document,
    pub pos: Pos,
    pub utf8: bool,
    /// The server's options for the feature.
    pub options: &'a Value,
}

impl At<'_> {
    fn position(&self) -> Value {
        let (line, character) = self.doc.to_lsp(self.pos, self.utf8);
        json!({"textDocument": {"uri": self.doc.uri.as_str()}, "position": {"line": line, "character": character}})
    }
}

/// (server, result, server uses UTF-8 positions)
pub(super) type Part = (usize, Value, bool);

pub(super) struct Cx<'a> {
    pub texts: Texts<'a>,
    pub path: &'a str,
}

pub(super) enum Next {
    Done(Value),
    /// Send `THEN` with each of these.
    Ask(Vec<Value>),
}

/// A `Request` as a value, so that jobs of every kind fit in one list.
pub(super) struct Row {
    pub name: &'static str,
    pub feature: &'static str,
    pub method: &'static str,
    pub merged: bool,
    pub then: Option<&'static Row>,
    pub params: fn(&At, &Value) -> Result<Option<Value>, String>,
    pub digest: fn(Cx, &[Part]) -> Result<Next, String>,
}

const fn row<R: Request>() -> Row {
    Row {
        name: R::NAME,
        feature: R::FEATURE,
        method: R::METHOD,
        merged: R::MERGED,
        then: R::THEN,
        params: |at, args| match R::Args::deserialize(args) {
            Ok(args) => Ok(R::params(at, args)),
            Err(e) => Err(format!("{}: {e}", R::NAME)),
        },
        digest: R::digest,
    }
}

/// A type that is not here is an error: nothing else uses it.
pub(super) static KINDS: &[Row] = &[
    row::<Hover>(),
    row::<PrepareRename>(),
    row::<Rename>(),
    row::<Calls<true>>(),
    row::<Calls<false>>(),
];

pub(super) fn find(name: &str) -> Option<&'static Row> {
    KINDS.iter().find(|row| row.name == name)
}

/// The methods of `KINDS`, those asked second included.
pub(super) fn methods() -> impl Iterator<Item = &'static str> {
    KINDS
        .iter()
        .flat_map(|row| std::iter::successors(Some(row), |row| row.then))
        .map(|row| row.method)
}

struct Hover;

impl Request for Hover {
    const NAME: &'static str = "hover";
    const FEATURE: &'static str = "hover";
    const METHOD: &'static str = "textDocument/hover";
    const MERGED: bool = true;
    type Args = IgnoredAny;

    fn digest(_: Cx, parts: &[Part]) -> Result<Next, String> {
        let text: Vec<String> = parts
            .iter()
            .map(|(_, v, _)| digest::markup(&v["contents"]))
            .filter(|s| !s.trim().is_empty())
            .collect();
        let text = (!text.is_empty()).then(|| text.join("\n\n---\n\n"));
        Ok(Next::Done(json!(text)))
    }
}

/// Whether a rename can happen, asked of whoever will rename.
struct PrepareRename;

impl Request for PrepareRename {
    const NAME: &'static str = "prepare-rename";
    const FEATURE: &'static str = "rename";
    const METHOD: &'static str = "textDocument/prepareRename";
    type Args = IgnoredAny;

    fn params(at: &At, _: IgnoredAny) -> Option<Value> {
        // Without it the server has no opinion: go ahead.
        (at.options["prepareProvider"] == true).then(|| at.position())
    }

    fn digest(mut cx: Cx, parts: &[Part]) -> Result<Next, String> {
        let (_, answer, utf8) = parts.first().ok_or("this cannot be renamed")?;
        let range = if answer["range"].is_object() {
            &answer["range"]
        } else {
            answer
        };
        if !range["start"].is_object() {
            return Ok(Next::Done(Value::Null)); // {defaultBehavior: true}
        }
        let mut at = |p: &Value| cx.texts.pos(cx.path, p, *utf8).0;
        Ok(Next::Done(
            json!({"start": at(&range["start"]), "end": at(&range["end"]), "placeholder": answer["placeholder"]}),
        ))
    }
}

struct Rename;

#[derive(Deserialize)]
struct NewName {
    name: String,
}

impl Request for Rename {
    const NAME: &'static str = "rename";
    const FEATURE: &'static str = "rename";
    const METHOD: &'static str = "textDocument/rename";
    type Args = NewName;

    fn params(at: &At, args: NewName) -> Option<Value> {
        let mut params = at.position();
        params["newName"] = json!(args.name);
        Some(params)
    }

    fn digest(mut cx: Cx, parts: &[Part]) -> Result<Next, String> {
        let Some((_, edit, utf8)) = parts.first() else {
            return Ok(Next::Done(Value::Null));
        };
        cx.texts.check_current(edit)?;
        Ok(Next::Done(digest::workspace_edit(
            &mut cx.texts,
            edit,
            *utf8,
        )))
    }
}

/// Who calls this (`INCOMING`), or what it calls: the server is first asked
/// what is here, then for the calls of each.
struct Calls<const INCOMING: bool>;
struct CallsOf<const INCOMING: bool>;

const fn calls_name(incoming: bool) -> &'static str {
    if incoming {
        "incoming-calls"
    } else {
        "outgoing-calls"
    }
}

impl<const INCOMING: bool> Request for Calls<INCOMING> {
    const NAME: &'static str = calls_name(INCOMING);
    const FEATURE: &'static str = "call-hierarchy";
    const METHOD: &'static str = "textDocument/prepareCallHierarchy";
    const THEN: Option<&'static Row> = Some(const { &row::<CallsOf<INCOMING>>() });
    type Args = IgnoredAny;

    fn digest(_: Cx, parts: &[Part]) -> Result<Next, String> {
        let items = parts.iter().filter_map(|(_, v, _)| v.as_array()).flatten();
        Ok(Next::Ask(items.map(|item| json!({"item": item})).collect()))
    }
}

impl<const INCOMING: bool> Request for CallsOf<INCOMING> {
    const NAME: &'static str = calls_name(INCOMING);
    const FEATURE: &'static str = "call-hierarchy";
    const METHOD: &'static str = if INCOMING {
        "callHierarchy/incomingCalls"
    } else {
        "callHierarchy/outgoingCalls"
    };
    type Args = IgnoredAny;

    fn digest(mut cx: Cx, parts: &[Part]) -> Result<Next, String> {
        let mut seen = HashSet::new();
        let mut out = vec![];
        for (_, calls, utf8) in parts {
            for call in calls.as_array().into_iter().flatten() {
                // A caller is shown where it calls; what is called, where it is defined.
                let item = &call[if INCOMING { "from" } else { "to" }];
                let Some(path) = digest::path_of(&item["uri"]) else {
                    continue;
                };
                let name = std::slice::from_ref(&item["selectionRange"]);
                let sites = call["fromRanges"]
                    .as_array()
                    .filter(|ranges| INCOMING && !ranges.is_empty())
                    .map_or(name, Vec::as_slice);
                // Where its name is: asking there gives its own calls.
                let (def, _) = cx.texts.pos(&path, &name[0]["start"], *utf8);
                for range in sites {
                    let mut place = cx.texts.place(&path, &range["start"], *utf8);
                    let at = (place["line"].as_u64(), place["col"].as_u64());
                    if seen.insert((path.clone(), at)) {
                        place["def"] = json!(def);
                        place["name"] = item["name"].clone();
                        out.push(place);
                    }
                }
            }
        }
        Ok(Next::Done(Value::Array(out)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_its_own_name_and_a_known_feature() {
        let mut names = HashSet::new();
        for row in KINDS {
            assert!(names.insert(row.name), "{} twice", row.name);
            assert!(crate::caps::feature(row.feature).implemented);
        }
    }
}
