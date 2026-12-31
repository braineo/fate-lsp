//! Settings for language servers, written the way VS Code writes them:
//! JSON whose top-level keys are dotted paths
//! (`"python.analysis.typeCheckingMode": "strict"`).
//!
//! Several layers are merged per file, later ones winning:
//!   1. the `settings` of the server definition
//!   2. the user file, `$XDG_CONFIG_HOME/fate-lsp/settings.json`
//!   3. `.vscode/settings.json`, from the project root down to the file
//!   4. `.fate-lsp.json`, likewise
//!   5. the Emacs variable `fate-lsp-settings` of the buffer

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Map, Value};

pub const PROJECT_FILE: &str = ".fate-lsp.json";
pub const VSCODE_FILE: &str = ".vscode/settings.json";

pub struct Layer {
    /// Where the values came from, for the report.
    pub name: String,
    pub tree: Value,
}

/// Deep-merge `over` into `base`; anything that is not an object replaces.
pub fn merge(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(base), Value::Object(over)) => {
            for (key, value) in over {
                merge(base.entry(key).or_insert(Value::Null), value);
            }
        }
        (base, over) => *base = over.clone(),
    }
}

/// Turn top-level dotted keys into nested objects. Language-specific blocks
/// (`"[python]": {..}`, `"[a][b]": {..}`) hold editor settings; they are kept
/// under their own `"[python]"` key and never sent to servers.
pub fn expand(flat: &Value) -> Value {
    let mut tree = Value::Object(Map::new());
    for (key, value) in flat.as_object().into_iter().flatten() {
        if key.starts_with('[') {
            for language in key.split(['[', ']']).filter(|l| !l.is_empty()) {
                let block = Value::Object(Map::from_iter([(format!("[{language}]"), expand(value))]));
                merge(&mut tree, &block);
            }
            continue;
        }
        let nested = key.rsplit('.').fold(value.clone(), |inner, part| Value::Object(Map::from_iter([(part.to_string(), inner)])));
        merge(&mut tree, &nested);
    }
    tree
}

/// `tree` without what only the editor reads.
pub fn for_server(mut tree: Value) -> Value {
    if let Some(map) = tree.as_object_mut() {
        map.retain(|key, _| !key.starts_with('[') && key != "fate-lsp");
    }
    tree
}

/// Set the top-level `key` of the settings file at `path`, creating it if
/// needed. A file with comments is left alone: rewriting would drop them.
pub fn write_key(path: &Path, key: &str, value: &Value) -> Result<(), String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".to_string(),
        Err(e) => return Err(e.to_string()),
    };
    let entry = format!("{}: {value}", Value::from(key));
    let mut parsed: Value = serde_json::from_str(&text).map_err(|_| format!("{} has comments or is not plain JSON; add this line to it yourself: {entry}", path.display()))?;
    parsed.as_object_mut().ok_or("the file is not a JSON object")?.insert(key.to_string(), value.clone());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let pretty = serde_json::to_string_pretty(&parsed).map_err(|e| e.to_string())?;
    std::fs::write(path, pretty + "\n").map_err(|e| e.to_string())
}

pub fn user_file() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(config.join("fate-lsp/settings.json"))
}

/// Like `expand`, for a server definition, where nested tables and dotted
/// keys may be mixed and null means "no settings".
pub fn expand_mixed(settings: &Value) -> Value {
    if settings.is_object() { expand(settings) } else { settings.clone() }
}

/// The part of `tree` a server asks for with `section` ("" is everything).
pub fn section<'a>(tree: &'a Value, section: &str) -> &'a Value {
    section.split('.').filter(|k| !k.is_empty()).fold(tree, |v, k| &v[k])
}

/// VS Code's settings files allow comments and trailing commas.
pub fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                out.push(c);
                while let Some(c) = chars.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(chars.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => while chars.next_if(|c| *c != '\n').is_some() {},
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut last = ' ';
                for c in chars.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
            }
            ',' => {
                // Dropped when only whitespace and comments separate it from a closing bracket.
                let rest: String = chars.clone().collect();
                if !strip_jsonc(&rest).trim_start().starts_with(['}', ']']) {
                    out.push(c);
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// "key.path = value" for every leaf, for the report.
pub fn leaves(tree: &Value, prefix: &str, out: &mut Vec<(String, Value)>) {
    match tree.as_object() {
        Some(map) if !map.is_empty() => {
            for (key, value) in map {
                leaves(value, &if prefix.is_empty() { key.clone() } else { format!("{prefix}.{key}") }, out);
            }
        }
        _ => out.push((prefix.to_string(), tree.clone())),
    }
}

/// Settings files, re-read when their modification time changes.
#[derive(Default)]
pub struct Files {
    /// Keyed by modification time and size: two writes within one clock
    /// tick have the same time.
    cache: HashMap<PathBuf, ((SystemTime, u64), Result<Value, String>)>,
}

impl Files {
    fn read(&mut self, path: &Path) -> Option<&Result<Value, String>> {
        let modified = std::fs::metadata(path).and_then(|m| Ok((m.modified()?, m.len()))).ok()?;
        if self.cache.get(path).is_none_or(|(at, _)| *at != modified) {
            let parsed = std::fs::read_to_string(path)
                .map_err(|e| e.to_string())
                .and_then(|text| serde_json::from_str::<Value>(&strip_jsonc(&text)).map_err(|e| e.to_string()))
                .map(|flat| expand(&flat));
            self.cache.insert(path.to_path_buf(), (modified, parsed));
        }
        self.cache.get(path).map(|(_, parsed)| parsed)
    }

    /// Forget what was read: a file was just written by the core itself.
    pub fn forget(&mut self) {
        self.cache.clear();
    }

    /// The file layers that apply to `file` (or to the root itself) in a
    /// project at `root`, in merge order. Broken files are reported in `errors`.
    pub fn layers(&mut self, root: &Path, file: Option<&Path>, errors: &mut Vec<String>) -> Vec<Layer> {
        // Directories from the root down to the file's own.
        let mut dirs: Vec<&Path> = file.and_then(Path::parent).into_iter().flat_map(Path::ancestors).take_while(|d| d.starts_with(root)).collect();
        if dirs.is_empty() {
            dirs.push(root);
        }
        dirs.reverse();
        let candidates = user_file().into_iter().chain([VSCODE_FILE, PROJECT_FILE].into_iter().flat_map(|name| dirs.iter().map(move |d| d.join(name))));
        let mut layers = vec![];
        for path in candidates {
            match self.read(&path) {
                Some(Ok(tree)) => {
                    let mut tree = tree.clone();
                    crate::config::fill_placeholders(&mut tree, root);
                    layers.push(Layer { name: path.display().to_string(), tree });
                }
                Some(Err(e)) => errors.push(format!("{}: {e}", path.display())),
                None => {}
            }
        }
        layers
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dotted_keys_merge_and_sections() {
        let tree = expand(&json!({
            "python.analysis.typeCheckingMode": "strict",
            "python.analysis": {"extraPaths": ["a"]},
            "python.pythonPath": "/usr/bin/python",
            "eslint.run": "onType",
            "[python]": {"editor.tabSize": 4},
        }));
        assert_eq!(tree["[python]"], json!({"editor": {"tabSize": 4}}));
        let tree = for_server(tree);
        assert_eq!(tree, json!({"python": {"analysis": {"typeCheckingMode": "strict", "extraPaths": ["a"]}, "pythonPath": "/usr/bin/python"}, "eslint": {"run": "onType"}}));
        assert_eq!(section(&tree, "python.analysis.typeCheckingMode"), "strict");
        assert_eq!(section(&tree, ""), &tree);
        assert!(section(&tree, "nothing.here").is_null());

        let mut merged = tree.clone();
        merge(&mut merged, &expand(&json!({"python.analysis.extraPaths": ["b"], "eslint": "off"})));
        assert_eq!(merged["python"]["analysis"], json!({"typeCheckingMode": "strict", "extraPaths": ["b"]}));
        assert_eq!(merged["eslint"], "off");

        let mut flat = vec![];
        leaves(&tree["eslint"], "eslint", &mut flat);
        assert_eq!(flat, [("eslint.run".to_string(), json!("onType"))]);
    }

    #[test]
    fn language_blocks_and_writing() {
        let tree = expand(&json!({"editor.defaultFormatter": "a.b", "[x][y]": {"editor.defaultFormatter": "c.d"}}));
        assert_eq!(tree["[y]"]["editor"]["defaultFormatter"], "c.d");
        assert_eq!(for_server(tree), json!({"editor": {"defaultFormatter": "a.b"}}));

        let dir = std::env::temp_dir().join(format!("fate-lsp-settings-{}", std::process::id()));
        let file = dir.join("deep/settings.json");
        write_key(&file, "fate-lsp.formatter.x", &json!("one")).unwrap();
        std::fs::write(&file, "{\"zebra\": 1, \"apple\": 2}").unwrap();
        write_key(&file, "fate-lsp.formatter.x", &json!("two")).unwrap();
        // Existing keys keep their order; the new one is added.
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\n  \"zebra\": 1,\n  \"apple\": 2,\n  \"fate-lsp.formatter.x\": \"two\"\n}\n");
        std::fs::write(&file, "{ // mine\n}").unwrap();
        assert!(write_key(&file, "k", &json!(1)).unwrap_err().contains("add this line to it yourself: \"k\": 1"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ // mine\n}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn jsonc() {
        let text = r#"{
            // a comment with "quotes" and a , comma
            "a": "http://not/a//comment", /* block
            comment */ "b": [1, 2, /* x */ ],
            "c": "trailing \" , }",
        }"#;
        let parsed: Value = serde_json::from_str(&strip_jsonc(text)).unwrap();
        assert_eq!(parsed, json!({"a": "http://not/a//comment", "b": [1, 2], "c": "trailing \" , }"}));
    }
}
