//! Settings for language servers, written the way VS Code writes them:
//! JSON whose top-level keys are dotted paths
//! (`"python.analysis.typeCheckingMode": "strict"`).
//!
//! Three layers are merged per file, later ones winning:
//!   1. the `settings` of the server definition
//!   2. the user file, `$XDG_CONFIG_HOME/fate-lsp/settings.json`
//!   3. `.vscode/settings.json`, from the repository root down to the file
//!
//! The core only reads these files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Map, Value};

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
                let block =
                    Value::Object(Map::from_iter([(format!("[{language}]"), expand(value))]));
                merge(&mut tree, &block);
            }
            continue;
        }
        let nested = key.rsplit('.').fold(value.clone(), |inner, part| {
            Value::Object(Map::from_iter([(part.to_string(), inner)]))
        });
        merge(&mut tree, &nested);
    }
    tree
}

/// `tree` without what only the editor reads.
pub fn for_server(mut tree: Value) -> Value {
    if let Some(map) = tree.as_object_mut() {
        map.retain(|key, _| !key.starts_with('['));
    }
    tree
}

pub fn user_file() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(config.join("fate-lsp/settings.json"))
}

/// Like `expand`, for a server definition, where nested tables and dotted
/// keys may be mixed and null means "no settings".
pub fn expand_mixed(settings: &Value) -> Value {
    if settings.is_object() {
        expand(settings)
    } else {
        settings.clone()
    }
}

/// The part of `tree` a server asks for with `section` ("" is everything).
pub fn section<'a>(tree: &'a Value, section: &str) -> &'a Value {
    section
        .split('.')
        .filter(|k| !k.is_empty())
        .fold(tree, |v, k| &v[k])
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
                leaves(
                    value,
                    &if prefix.is_empty() {
                        key.clone()
                    } else {
                        format!("{prefix}.{key}")
                    },
                    out,
                );
            }
        }
        _ => out.push((prefix.to_string(), tree.clone())),
    }
}

/// Settings files, re-read when their modification time changes.
/// A settings file as last read: its time and size then, and what it held.
type Read = ((SystemTime, u64), Result<Value, String>);

#[derive(Default)]
pub struct Files {
    /// Keyed by modification time and size: two writes within one clock
    /// tick have the same time.
    cache: HashMap<PathBuf, Read>,
}

impl Files {
    fn read(&mut self, path: &Path) -> Option<&Result<Value, String>> {
        let modified = std::fs::metadata(path)
            .and_then(|m| Ok((m.modified()?, m.len())))
            .ok()?;
        if self.cache.get(path).is_none_or(|(at, _)| *at != modified) {
            let parsed = std::fs::read_to_string(path)
                .map_err(|e| e.to_string())
                .and_then(|text| {
                    serde_json::from_str::<Value>(&strip_jsonc(&text)).map_err(|e| e.to_string())
                })
                .map(|flat| expand(&flat));
            self.cache.insert(path.to_path_buf(), (modified, parsed));
        }
        self.cache.get(path).map(|(_, parsed)| parsed)
    }

    /// The file layers that apply to `file` (or to the root itself) in a
    /// project at `root`, in merge order. Broken files are reported in `errors`.
    pub fn layers(
        &mut self,
        root: &Path,
        file: Option<&Path>,
        errors: &mut Vec<String>,
    ) -> Vec<Layer> {
        // Directories from the repository (or, outside one, the server's
        // root) down to the file's own; without a file, down to the root.
        let leaf = file
            .and_then(Path::parent)
            .filter(|d| d.starts_with(root))
            .unwrap_or(root);
        let top = crate::config::repository(leaf)
            .filter(|repo| leaf.starts_with(repo))
            .unwrap_or(root);
        let mut dirs: Vec<&Path> = leaf
            .ancestors()
            .take_while(|d| d.starts_with(top))
            .collect();
        dirs.reverse();
        let candidates = user_file()
            .into_iter()
            .chain(dirs.iter().map(|d| d.join(VSCODE_FILE)));
        let mut layers = vec![];
        for path in candidates {
            match self.read(&path) {
                Some(Ok(tree)) => {
                    let mut tree = tree.clone();
                    crate::config::fill_placeholders(&mut tree, root);
                    layers.push(Layer {
                        name: path.display().to_string(),
                        tree,
                    });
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
        assert_eq!(
            tree,
            json!({"python": {"analysis": {"typeCheckingMode": "strict", "extraPaths": ["a"]}, "pythonPath": "/usr/bin/python"}, "eslint": {"run": "onType"}})
        );
        assert_eq!(section(&tree, "python.analysis.typeCheckingMode"), "strict");
        assert_eq!(section(&tree, ""), &tree);
        assert!(section(&tree, "nothing.here").is_null());

        let mut merged = tree.clone();
        merge(
            &mut merged,
            &expand(&json!({"python.analysis.extraPaths": ["b"], "eslint": "off"})),
        );
        assert_eq!(
            merged["python"]["analysis"],
            json!({"typeCheckingMode": "strict", "extraPaths": ["b"]})
        );
        assert_eq!(merged["eslint"], "off");

        let mut flat = vec![];
        leaves(&tree["eslint"], "eslint", &mut flat);
        assert_eq!(flat, [("eslint.run".to_string(), json!("onType"))]);
    }

    #[test]
    fn language_blocks() {
        let tree = expand(
            &json!({"editor.defaultFormatter": "a.b", "[x][y]": {"editor.defaultFormatter": "c.d"}}),
        );
        assert_eq!(tree["[y]"]["editor"]["defaultFormatter"], "c.d");
        assert_eq!(
            for_server(tree),
            json!({"editor": {"defaultFormatter": "a.b"}})
        );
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
        assert_eq!(
            parsed,
            json!({"a": "http://not/a//comment", "b": [1, 2], "c": "trailing \" , }"})
        );
    }
}
