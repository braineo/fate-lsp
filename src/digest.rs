//! Turn raw LSP results into the small, editor-shaped values Emacs receives.
//! Pure functions: positions are converted through `Texts`, which knows the
//! text of open documents and reads other files from disk on demand.

use std::collections::HashMap;

use serde_json::{json, Value};
use url::Url;

use crate::document::Document;
use crate::wire::Pos;

/// Line lookup for any file a result may point into.
pub struct Texts<'a> {
    pub docs: &'a HashMap<String, Document>,
    disk: HashMap<String, Option<String>>,
}

impl<'a> Texts<'a> {
    pub fn new(docs: &'a HashMap<String, Document>) -> Texts<'a> {
        Texts { docs, disk: HashMap::new() }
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
        let chars = text.get(..col as usize).map_or(0, |before| before.chars().count());
        json!({"path": path, "line": line, "col": col, "chars": chars, "text": text.trim()})
    }

    /// An LSP position in `path` as an editor position, plus that line's text.
    pub fn pos(&mut self, path: &str, position: &Value, utf8: bool) -> (Pos, String) {
        let line = position["line"].as_u64().unwrap_or(0) as u32;
        let character = position["character"].as_u64().unwrap_or(0) as u32;
        let text = self.line(path, line).unwrap_or_default();
        ((line, column_to_bytes(&text, character, utf8)), text)
    }
}

/// A column in the server's encoding as a UTF-8 byte offset into `line`.
pub fn column_to_bytes(line: &str, character: u32, utf8: bool) -> u32 {
    if utf8 {
        return character.min(line.len() as u32);
    }
    let mut units = 0;
    for (bytes, c) in line.char_indices() {
        if units >= character {
            return bytes as u32;
        }
        units += c.len_utf16() as u32;
    }
    line.len() as u32
}

pub fn path_of(uri: &Value) -> Option<String> {
    Url::parse(uri.as_str()?).ok()?.to_file_path().ok()?.to_str().map(String::from)
}

/// MarkupContent, MarkedString or an array of them, as one markdown string.
pub fn markup(contents: &Value) -> String {
    match contents {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(markup).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n"),
        Value::Object(_) => match (contents["language"].as_str(), contents["value"].as_str()) {
            (Some(language), Some(value)) => format!("```{language}\n{value}\n```"),
            (None, Some(value)) => value.to_string(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// Location, Location[] or LocationLink[] from any number of servers.
pub fn locations(texts: &mut Texts, parts: &[(Value, bool)]) -> Value {
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for (result, utf8) in parts {
        let items = match result {
            Value::Array(items) => items.clone(),
            Value::Object(_) => vec![result.clone()],
            _ => vec![],
        };
        for item in items {
            let (uri, range) = if item["targetUri"].is_string() {
                (&item["targetUri"], &item["targetSelectionRange"])
            } else {
                (&item["uri"], &item["range"])
            };
            let Some(path) = path_of(uri) else { continue };
            let place = texts.place(&path, &range["start"], *utf8);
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
            let range = if edit["range"].is_object() { &edit["range"] } else { &edit["insert"] };
            json!({
                "start": texts.pos(path, &range["start"], utf8).0,
                "end": texts.pos(path, &range["end"], utf8).0,
                "text": edit["newText"].as_str().unwrap_or_default(),
            })
        })
        .collect()
}

/// A WorkspaceEdit as {files: [{path, edits}], unsupported: [..]}.
/// File create/rename/delete operations are reported, never silently dropped.
pub fn workspace_edit(texts: &mut Texts, edit: &Value, utf8: bool) -> Value {
    let mut files: Vec<(String, Vec<Value>)> = vec![];
    let mut unsupported = vec![];
    let mut add = |path: String, edits: Vec<Value>| match files.iter_mut().find(|(p, _)| *p == path) {
        Some((_, existing)) => existing.extend(edits),
        None => files.push((path, edits)),
    };
    if let Some(changes) = edit["documentChanges"].as_array() {
        for change in changes {
            if let Some(kind) = change["kind"].as_str() {
                unsupported.push(format!("{kind} file"));
            } else if let Some(path) = path_of(&change["textDocument"]["uri"]) {
                let edits = text_edits(texts, &path, &change["edits"], utf8);
                add(path, edits);
            }
        }
    } else if let Some(changes) = edit["changes"].as_object() {
        for (uri, edits) in changes {
            if let Some(path) = path_of(&json!(uri)) {
                let edits = text_edits(texts, &path, edits, utf8);
                add(path, edits);
            }
        }
    }
    let files: Vec<Value> = files.into_iter().map(|(path, edits)| json!({"path": path, "edits": edits})).collect();
    json!({"files": files, "unsupported": unsupported})
}

/// DocumentSymbol[] (nested) or SymbolInformation[] (flat) for one document.
pub fn symbols(doc: &Document, result: &Value, utf8: bool) -> Value {
    fn convert(doc: &Document, symbol: &Value, utf8: bool) -> Value {
        let range = if symbol["selectionRange"].is_object() { &symbol["selectionRange"] } else { &symbol["location"]["range"] };
        let start = &range["start"];
        let children: Vec<Value> = symbol["children"].as_array().into_iter().flatten().map(|c| convert(doc, c, utf8)).collect();
        json!({
            "name": symbol["name"].as_str().unwrap_or_default(),
            "kind": symbol["kind"].as_u64().unwrap_or(0),
            "container": symbol["containerName"].as_str(),
            "pos": doc.from_lsp(start["line"].as_u64().unwrap_or(0) as u32, start["character"].as_u64().unwrap_or(0) as u32, utf8),
            "children": children,
        })
    }
    result.as_array().into_iter().flatten().map(|s| convert(doc, s, utf8)).collect()
}

/// The active signature as {label, doc, param: [start, end] in chars or null}.
pub fn signature(result: &Value) -> Value {
    let active = result["activeSignature"].as_u64().unwrap_or(0) as usize;
    let Some(sig) = result["signatures"].as_array().and_then(|s| s.get(active).or(s.first())) else { return Value::Null };
    let label = sig["label"].as_str().unwrap_or_default();
    let index = sig["activeParameter"].as_u64().or(result["activeParameter"].as_u64()).unwrap_or(0) as usize;
    let param = sig["parameters"].as_array().and_then(|p| p.get(index)).and_then(|p| match &p["label"] {
        // Offsets are UTF-16 units into the label; Emacs wants characters.
        Value::Array(range) => {
            let chars = |units: u64| label.chars().scan(0, |seen, c| { let at = *seen; *seen += c.len_utf16() as u64; Some(at) }).take_while(|at| *at < units).count();
            Some((chars(range.first()?.as_u64()?), chars(range.get(1)?.as_u64()?)))
        }
        Value::String(text) => label.find(text.as_str()).map(|at| {
            let start = label[..at].chars().count();
            (start, start + text.chars().count())
        }),
        _ => None,
    });
    json!({"label": label, "doc": markup(&sig["documentation"]), "param": param})
}

/// InlayHint[] as [{pos, text, left, right}].
pub fn inlay_hints(doc: &Document, parts: &[(Value, bool)]) -> Value {
    let mut out = vec![];
    for (result, utf8) in parts {
        for hint in result.as_array().into_iter().flatten() {
            let text = match &hint["label"] {
                Value::String(s) => s.clone(),
                Value::Array(parts) => parts.iter().filter_map(|p| p["value"].as_str()).collect(),
                _ => continue,
            };
            let p = &hint["position"];
            out.push(json!({
                "pos": doc.from_lsp(p["line"].as_u64().unwrap_or(0) as u32, p["character"].as_u64().unwrap_or(0) as u32, *utf8),
                "text": text,
                "left": hint["paddingLeft"].as_bool().unwrap_or(false),
                "right": hint["paddingRight"].as_bool().unwrap_or(false),
            }));
        }
    }
    Value::Array(out)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }

    #[test]
    fn workspace_edit_groups_files_and_reports_file_operations() {
        let docs = HashMap::new();
        let edit = json!({"documentChanges": [
            {"textDocument": {"uri": "file:///nonexistent/a.rs", "version": 1}, "edits": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "newText": "x"}]},
            {"kind": "rename", "oldUri": "file:///a", "newUri": "file:///b"},
        ]});
        let out = workspace_edit(&mut Texts::new(&docs), &edit, true);
        assert_eq!(out["files"][0]["path"], "/nonexistent/a.rs");
        assert_eq!(out["files"][0]["edits"][0]["text"], "x");
        assert_eq!(out["unsupported"], json!(["rename file"]));
    }
}
