//! Turn raw LSP results into the small, editor-shaped values Emacs receives.
//! Pure functions: positions are converted through `Texts`, which knows the
//! text of open documents and reads other files from disk on demand.

use std::collections::HashMap;

use serde_json::{Value, json};
use url::Url;

use crate::document::Document;
use crate::wire::Pos;

/// Line lookup for any file a result may point into.
pub struct Texts<'a> {
    docs: &'a HashMap<String, Document>,
    disk: HashMap<String, Option<String>>,
}

impl<'a> Texts<'a> {
    pub fn new(docs: &'a HashMap<String, Document>) -> Texts<'a> {
        Texts {
            docs,
            disk: HashMap::new(),
        }
    }

    /// Versioned edits must be for the text Emacs has now, or they would land
    /// in the wrong place.
    pub fn check_current(&self, edit: &Value) -> Result<(), &'static str> {
        for change in edit["documentChanges"].as_array().into_iter().flatten() {
            let doc = path_of(&change["textDocument"]["uri"]).and_then(|p| self.docs.get(&p));
            if let (Some(doc), Some(version)) = (doc, change["textDocument"]["version"].as_i64())
                && version != i64::from(doc.version)
            {
                return Err("the buffer changed while the server was working");
            }
        }
        Ok(())
    }

    /// The text of line `line` in `path`, without its line ending.
    fn line(&mut self, path: &str, line: u32) -> Option<String> {
        let text = match self.docs.get(path) {
            Some(doc) => doc.text.get_line(line as usize).map(|l| l.to_string()),
            None => self
                .disk
                .entry(path.to_string())
                .or_insert_with(|| std::fs::read_to_string(path).ok())
                .as_ref()
                .and_then(|text| text.split('\n').nth(line as usize).map(String::from)),
        };
        text.map(|l| l.trim_end_matches(['\n', '\r']).to_string())
    }

    /// Like `pos`, plus the column in characters, which is what xref wants.
    pub fn place(&mut self, path: &str, position: &Value, utf8: bool) -> Value {
        let ((line, col), text) = self.pos(path, position, utf8);
        let chars = text
            .get(..col as usize)
            .map_or(0, |before| before.chars().count());
        json!({"path": path, "line": line, "col": col, "chars": chars, "text": text.trim()})
    }

    /// An LSP position in `path` as an editor position, plus that line's text.
    pub fn pos(&mut self, path: &str, position: &Value, utf8: bool) -> (Pos, String) {
        let line = position["line"].as_u64().unwrap_or(0).fit();
        let character = position["character"].as_u64().unwrap_or(0).fit();
        let text = self.line(path, line).unwrap_or_default();
        ((line, column_to_bytes(&text, character, utf8)), text)
    }
}

/// A column in the server's encoding as a UTF-8 byte offset into `line`.
pub fn column_to_bytes(line: &str, character: u32, utf8: bool) -> u32 {
    if utf8 {
        return character.min(line.len().fit());
    }
    let mut units = 0;
    for (bytes, c) in line.char_indices() {
        if units >= character {
            return bytes.fit();
        }
        units += c.len_utf16().fit();
    }
    line.len().fit()
}

pub fn path_of(uri: &Value) -> Option<String> {
    Url::parse(uri.as_str()?)
        .ok()?
        .to_file_path()
        .ok()?
        .to_str()
        .map(String::from)
}

/// MarkupContent, MarkedString or an array of them, as one markdown string.
pub fn markup(contents: &Value) -> String {
    match contents {
        Value::String(s) => s.clone(),
        Value::Array(items) => items
            .iter()
            .map(markup)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(_) => match (contents["language"].as_str(), contents["value"].as_str()) {
            (Some(language), Some(value)) => format!("```{language}\n{value}\n```"),
            (None, Some(value)) => value.to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// What a server responded with, and not null.
pub struct Response {
    pub server: usize,
    /// Which of the params sent it is about, when there were several.
    pub nth: usize,
    pub result: Value,
    /// Its positions count UTF-8 bytes.
    pub utf8: bool,
}

impl Response {
    /// The items of a result that is a list.
    pub fn items(&self) -> impl Iterator<Item = &Value> {
        self.result.as_array().into_iter().flatten()
    }
}

/// Location, Location[] or LocationLink[] from any number of servers.
pub fn locations(texts: &mut Texts, responses: &[Response]) -> Value {
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for response in responses {
        let items = match &response.result {
            Value::Array(items) => items.as_slice(),
            result @ Value::Object(_) => std::slice::from_ref(result),
            _ => &[],
        };
        for item in items {
            let (uri, range) = if item["targetUri"].is_string() {
                (&item["targetUri"], &item["targetSelectionRange"])
            } else {
                (&item["uri"], &item["range"])
            };
            let Some(path) = path_of(uri) else { continue };
            let place = texts.place(&path, &range["start"], response.utf8);
            if seen.insert((path, place["line"].as_u64(), place["col"].as_u64())) {
                out.push(place);
            }
        }
    }
    Value::Array(out)
}

/// TextEdit[] for `path` as [{start, end, text}] in editor positions.
pub fn text_edits(texts: &mut Texts, path: &str, edits: &Value, utf8: bool) -> Vec<Value> {
    edits
        .as_array()
        .into_iter()
        .flatten()
        .map(|edit| {
            // InsertReplaceEdit is never requested, but tolerate it.
            let range = if edit["range"].is_object() {
                &edit["range"]
            } else {
                &edit["insert"]
            };
            json!({
                "start": texts.pos(path, &range["start"], utf8).0,
                "end": texts.pos(path, &range["end"], utf8).0,
                "text": edit["newText"].as_str().unwrap_or_default(),
            })
        })
        .collect()
}

/// A WorkspaceEdit as {changes: [..]}, to be applied in order. An entry is
/// {path, edits} or a file operation: {op: "create", path, overwrite, lenient},
/// {op: "rename", from, path, overwrite, lenient} or
/// {op: "delete", path, recursive, lenient}. `lenient` means a file that is
/// already there (or already gone) is not an error.
pub fn workspace_edit(texts: &mut Texts, edit: &Value, utf8: bool) -> Value {
    let mut changes: Vec<Value> = vec![];
    // All text edits for one file refer to the text as it is now, so they are
    // kept together even when the server splits them up.
    fn add(changes: &mut Vec<Value>, path: String, edits: Vec<Value>) {
        match changes
            .iter_mut()
            .find(|c| c["op"].is_null() && c["path"] == path.as_str())
        {
            Some(existing) => existing["edits"]
                .as_array_mut()
                .expect("edits entry")
                .extend(edits),
            None => changes.push(json!({"path": path, "edits": edits})),
        }
    }
    if let Some(list) = edit["documentChanges"].as_array() {
        for change in list {
            let options = &change["options"];
            let file = |key: &str| path_of(&change[key]);
            match change["kind"].as_str() {
                None => {
                    if let Some(path) = path_of(&change["textDocument"]["uri"]) {
                        let edits = text_edits(texts, &path, &change["edits"], utf8);
                        add(&mut changes, path, edits);
                    }
                }
                Some("create") => changes.extend(file("uri").map(|path| json!({"op": "create", "path": path, "overwrite": options["overwrite"] == true, "lenient": options["ignoreIfExists"] == true}))),
                Some("rename") => changes.extend(file("oldUri").zip(file("newUri")).map(|(from, path)| json!({"op": "rename", "from": from, "path": path, "overwrite": options["overwrite"] == true, "lenient": options["ignoreIfExists"] == true}))),
                Some("delete") => changes.extend(file("uri").map(|path| json!({"op": "delete", "path": path, "recursive": options["recursive"] == true, "lenient": options["ignoreIfNotExists"] == true}))),
                Some(other) => changes.push(json!({"op": other})), // Emacs refuses what it does not know
            }
        }
    } else if let Some(map) = edit["changes"].as_object() {
        for (uri, edits) in map {
            if let Some(path) = path_of(&json!(uri)) {
                let edits = text_edits(texts, &path, edits, utf8);
                add(&mut changes, path, edits);
            }
        }
    }
    json!({"changes": changes})
}

/// DocumentSymbol[] (nested) or SymbolInformation[] (flat) for one document.
pub fn symbols(doc: &Document, result: &Value, utf8: bool) -> Value {
    fn convert(doc: &Document, symbol: &Value, utf8: bool) -> Value {
        let range = if symbol["selectionRange"].is_object() {
            &symbol["selectionRange"]
        } else {
            &symbol["location"]["range"]
        };
        let start = &range["start"];
        // All of the symbol, where `pos` is its name.
        let whole = if symbol["range"].is_object() {
            &symbol["range"]
        } else {
            range
        };
        let at = |p: &Value| {
            doc.from_lsp(
                p["line"].as_u64().unwrap_or(0).fit(),
                p["character"].as_u64().unwrap_or(0).fit(),
                utf8,
            )
        };
        let children: Vec<Value> = symbol["children"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| convert(doc, c, utf8))
            .collect();
        json!({
            "name": symbol["name"].as_str().unwrap_or_default(),
            "kind": symbol["kind"].as_u64().unwrap_or(0),
            "container": symbol["containerName"].as_str(),
            "pos": at(start),
            "from": at(&whole["start"]),
            "to": at(&whole["end"]),
            "children": children,
        })
    }
    result
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| convert(doc, s, utf8))
        .collect()
}

/// The active signature as {label, doc, param: [start, end] in chars or
/// null, pdoc: what the active parameter is for}, with `index` and `all`
/// (every overload in that shape) when there are several.
pub fn signature(result: &Value) -> Value {
    let Some(signatures) = result["signatures"].as_array().filter(|s| !s.is_empty()) else {
        return Value::Null;
    };
    let active: usize = result["activeSignature"].as_u64().unwrap_or(0).fit();
    let active = if active < signatures.len() { active } else { 0 };
    let all: Vec<Value> = signatures
        .iter()
        .map(|sig| one_signature(sig, result))
        .collect();
    let mut shown = all[active].clone();
    if all.len() > 1 {
        shown["index"] = json!(active);
        shown["all"] = json!(all);
    }
    shown
}

fn one_signature(sig: &Value, result: &Value) -> Value {
    let label = sig["label"].as_str().unwrap_or_default();
    let index: usize = sig["activeParameter"]
        .as_u64()
        .or(result["activeParameter"].as_u64())
        .unwrap_or(0)
        .fit();
    let parameter = sig["parameters"].as_array().and_then(|p| p.get(index));
    let param = parameter.and_then(|p| match &p["label"] {
        // Offsets are UTF-16 units into the label; Emacs wants characters.
        Value::Array(range) => {
            let chars = |units: u64| {
                label
                    .chars()
                    .scan(0, |seen, c| {
                        let at = *seen;
                        *seen += c.len_utf16() as u64;
                        Some(at)
                    })
                    .take_while(|at| *at < units)
                    .count()
            };
            Some((
                chars(range.first()?.as_u64()?),
                chars(range.get(1)?.as_u64()?),
            ))
        }
        Value::String(text) => label.find(text.as_str()).map(|at| {
            let start = label[..at].chars().count();
            (start, start + text.chars().count())
        }),
        _ => None,
    });
    let pdoc = parameter.map_or(String::new(), |p| markup(&p["documentation"]));
    json!({"label": label, "doc": markup(&sig["documentation"]), "param": param, "pdoc": pdoc})
}

/// InlayHint[] as [{pos, text, left, right}].
pub fn inlay_hints(doc: &Document, responses: &[Response]) -> Value {
    let mut out = vec![];
    for response in responses {
        for hint in response.items() {
            let text = match &hint["label"] {
                Value::String(s) => s.clone(),
                Value::Array(parts) => parts.iter().filter_map(|p| p["value"].as_str()).collect(),
                _ => continue,
            };
            let p = &hint["position"];
            out.push(json!({
                "pos": doc.from_lsp(p["line"].as_u64().unwrap_or(0).fit(), p["character"].as_u64().unwrap_or(0).fit(), response.utf8),
                "text": text,
                "left": hint["paddingLeft"].as_bool().unwrap_or(false),
                "right": hint["paddingRight"].as_bool().unwrap_or(false),
            }));
        }
    }
    Value::Array(out)
}

/// Line, start and end byte column, type and modifiers.
pub type Token = [u32; 5];

/// Those of `tokens`, sorted by line, on the lines `first` to `last`.
pub fn tokens_between(tokens: &[Token], first: u32, last: u32) -> &[Token] {
    let from = tokens.partition_point(|t| t[0] < first);
    let to = tokens.partition_point(|t| t[0] <= last);
    &tokens[from..to.max(from)]
}

/// SemanticTokens as they are sent to Emacs, in `legend`'s numbers.
pub fn semantic_tokens(doc: &Document, result: &Value, utf8: bool) -> Vec<Token> {
    let numbers: Vec<u32> = result["data"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| n.as_u64().unwrap_or(0).fit())
        .collect();
    let (mut line, mut start) = (0u32, 0u32);
    let mut data = Vec::with_capacity(numbers.len() / 5);
    for token in numbers.as_chunks::<5>().0 {
        // Each token is placed relative to the one before it.
        if token[0] > 0 {
            line += token[0];
            start = token[1];
        } else {
            start += token[1];
        }
        let from = doc.from_lsp(line, start, utf8);
        let to = doc.from_lsp(line, start + token[2], utf8);
        data.push([from.0, from.1, to.1, token[3], token[4]]);
    }
    data
}

/// {types, modifiers, data}: the names of the server's legend, and the
/// numbers of `tokens` one after another.
pub fn with_legend(tokens: &[Token], legend: &Value) -> Value {
    json!({"types": legend["tokenTypes"], "modifiers": legend["tokenModifiers"], "data": tokens.as_flattened()})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_of_some_lines() {
        let tokens = [1, 1, 4, 7].map(|line| [line, 0, 1, 0, 0]);
        let count = |first, last| tokens_between(&tokens, first, last).len();
        assert_eq!(
            [
                count(0, 9),
                count(1, 1),
                count(2, 3),
                count(4, 7),
                count(8, 9),
                count(5, 2)
            ],
            [4, 2, 0, 2, 0, 0]
        );
    }

    #[test]
    fn columns_and_markup() {
        assert_eq!(column_to_bytes("é😀x", 3, false), 6);
        assert_eq!(column_to_bytes("é😀x", 99, false), 7);
        assert_eq!(column_to_bytes("abc", 2, true), 2);
        let hover = json!([{"language": "rust", "value": "fn f()"}, "", {"kind": "markdown", "value": "Docs"}]);
        assert_eq!(markup(&hover), "```rust\nfn f()\n```\n\nDocs");
    }

    #[test]
    fn signature_parameter_offsets() {
        let result = json!({"activeParameter": 1, "signatures": [{"label": "f(é: u8, b: u8)",
            "parameters": [{"label": [2, 7]}, {"label": "b: u8"}]}]});
        assert_eq!(signature(&result)["param"], json!([9, 14]));
        let by_offset = json!({"activeParameter": 0, "signatures": [{"label": "f(é: u8)", "parameters": [{"label": [2, 7]}]}]});
        assert_eq!(signature(&by_offset)["param"], json!([2, 7]));
        // Several overloads: the active one on top, all of them listed, each
        // with what its active parameter is for.
        let two = json!({"activeSignature": 1, "activeParameter": 0, "signatures": [
            {"label": "f()"},
            {"label": "f(a: u8)", "documentation": "Does f.", "parameters": [{"label": "a: u8", "documentation": "how many"}]}]});
        let shown = signature(&two);
        assert_eq!(
            (
                &shown["label"],
                &shown["index"],
                &shown["pdoc"],
                &shown["doc"]
            ),
            (
                &json!("f(a: u8)"),
                &json!(1),
                &json!("how many"),
                &json!("Does f.")
            )
        );
        assert_eq!(shown["all"][0]["label"], "f()");
        assert_eq!(signature(&json!({"signatures": []})), Value::Null);
    }

    #[test]
    fn workspace_edit_keeps_order_and_groups_text_edits() {
        let docs = HashMap::new();
        let insert = |text: &str| json!({"textDocument": {"uri": "file:///nonexistent/a.rs", "version": 1}, "edits": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "newText": text}]});
        let edit = json!({"documentChanges": [
            {"kind": "create", "uri": "file:///nonexistent/a.rs", "options": {"ignoreIfExists": true}},
            insert("x"),
            {"kind": "rename", "oldUri": "file:///a", "newUri": "file:///b"},
            insert("y"),
            {"kind": "delete", "uri": "file:///c", "options": {"recursive": true}},
        ]});
        let out = workspace_edit(&mut Texts::new(&docs), &edit, true);
        let changes = out["changes"].as_array().unwrap();
        assert_eq!(changes.len(), 4);
        assert_eq!(
            changes[0],
            json!({"op": "create", "path": "/nonexistent/a.rs", "overwrite": false, "lenient": true})
        );
        assert_eq!(changes[1]["edits"].as_array().unwrap().len(), 2);
        assert_eq!(
            (&changes[2]["from"], &changes[2]["path"]),
            (&json!("/a"), &json!("/b"))
        );
        assert_eq!(changes[3]["recursive"], true);
    }
}

/// A number from a server, or a length, as the smaller type that lines,
/// columns and kinds are kept in. One that does not fit becomes the largest
/// that does, never a small wrapped-around one.
pub trait Fit<T> {
    fn fit(self) -> T;
}

macro_rules! fit {
    ($($from:ty => $to:ty),*) => {$(
        impl Fit<$to> for $from {
            fn fit(self) -> $to {
                <$to>::try_from(self).unwrap_or(<$to>::MAX)
            }
        }
    )*};
}
fit!(u64 => u32, u64 => u8, u64 => usize, usize => u32);

#[test]
fn numbers_that_do_not_fit_saturate() {
    assert_eq!(
        (
            Fit::<u32>::fit(7u64),
            Fit::<u32>::fit(u64::MAX),
            Fit::<u8>::fit(300u64)
        ),
        (7, u32::MAX, 255)
    );
}
