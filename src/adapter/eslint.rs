//! ESLint (vscode-eslint-language-server): settings per file, its own
//! requests and notifications.

use super::{Adapter, Effect};
use serde_json::{Value, json};
use std::path::Path;

pub struct Eslint;

// Everything here follows the VS Code extension dbaeumer.vscode-eslint
// 3.0.34 (client/out/extension.js) and was checked against the server in
// vscode-langservers-extracted 4.10.0, which is older and less forgiving.

impl Adapter for Eslint {
    /// The server asks for everything (section "") for one file and wants
    /// the object the extension builds from the user's `eslint.*` settings.
    fn settings(&self, tree: &mut Value, root: &Path, file: Option<&Path>) {
        let user = tree["eslint"].take();
        let get = |key: &str, default: Value| match crate::settings::section(&user, key) {
            Value::Null => default,
            found => found.clone(),
        };
        let uri = url::Url::from_file_path(root).map_or_default(String::from);
        let name = root
            .file_name()
            .map_or_default(|n| n.to_string_lossy().to_string());
        let mut out = json!({
            // ponytail: the extension also consults `eslint.validate` and
            // `eslint.probe` per language; here the language's server list
            // in the configuration decides which files ESLint sees.
            "validate": if get("enabled", json!(true)) == false { "off" } else { "on" },
            "packageManager": get("packageManager", json!("npm")),
            "useESLintClass": get("useESLintClass", json!(false)),
            "useRealpaths": get("useRealpaths", json!(false)),
            // The extension omits this unless it is true; older servers read
            // `experimental.useFlatConfig` without checking that it is there.
            "experimental": {"useFlatConfig": get("experimental.useFlatConfig", json!(false)) == true},
            "codeActionOnSave": {"mode": if get("codeActionsOnSave.mode", Value::Null) == "problems" { "problems" } else { "all" }},
            "format": get("format.enable", json!(false)) == true,
            "quiet": get("quiet", json!(false)),
            "bulkSuppression": {"enable": get("bulkSuppression.enable", json!(false)), "severity": get("bulkSuppression.severity", json!("info"))},
            "onIgnoredFiles": match get("onIgnoredFiles", Value::Null).as_str() { Some(level @ ("warn" | "error")) => level.to_string(), _ => "off".to_string() },
            "options": get("options", json!({})),
            "rulesCustomizations": get("rules.customizations", json!([])),
            "run": get("run", json!("onType")),
            "problems": {"shortenToSingleLine": get("problems.shortenToSingleLine", json!(false))},
            // An explicit null: the server tests `nodePath !== null`.
            "nodePath": get("nodePath", Value::Null),
            "workspaceFolder": {"uri": uri, "name": name},
            "codeAction": {
                "disableRuleComment": get("codeAction.disableRuleComment", json!({"enable": true, "location": "separateLine", "commentStyle": "line"})),
                "showDocumentation": get("codeAction.showDocumentation", json!({"enable": true})),
            },
        });
        // Left out unless the user set them, as the extension does: the
        // server resolves the library differently when one is given.
        for (key, value) in [
            ("useFlatConfig", get("useFlatConfig", Value::Null)),
            (
                "workingDirectory",
                working_directory(&get("workingDirectories", Value::Null), root, file)
                    .unwrap_or(Value::Null),
            ),
        ] {
            if !value.is_null() {
                out[key] = value;
            }
        }
        for (key, to) in [
            ("codeActionsOnSave.rules", "rules"),
            ("codeActionsOnSave.options", "options"),
        ] {
            let value = get(key, Value::Null);
            if !value.is_null() {
                out["codeActionOnSave"][to] = value;
            }
        }
        let location = get("bulkSuppression.location", Value::Null);
        if !location.is_null() {
            out["bulkSuppression"]["location"] = location;
        }
        *tree = out;
    }

    fn request(&self, method: &str, params: &Value) -> Option<(Value, Vec<Effect>)> {
        let warn = |what: &str, uri: &Value| {
            vec![Effect::Status {
                level: 2,
                text: format!(
                    "{what} {}",
                    crate::results::path_of(uri).unwrap_or_default()
                ),
            }]
        };
        Some(match method {
            "eslint/openDoc" => (
                json!({}),
                params["url"]
                    .as_str()
                    .map(|url| Effect::OpenUrl(url.to_string()))
                    .into_iter()
                    .collect(),
            ),
            "eslint/noLibrary" => (
                json!({}),
                warn("no eslint library found for", &params["source"]["uri"]),
            ),
            "eslint/noConfig" => (
                json!({}),
                warn("no ESLint configuration for", &params["document"]["uri"]),
            ),
            "eslint/probeFailed" => (
                json!({}),
                warn("ESLint is not set up for", &params["textDocument"]["uri"]),
            ),
            _ => return None,
        })
    }

    fn notification(&self, method: &str, params: &Value) -> Option<Vec<Effect>> {
        match method {
            "eslint/status" => {
                let (level, text) = match params["state"].as_u64() {
                    Some(3) => (1, "error"),
                    Some(2) => (2, "warning"),
                    _ => (3, ""),
                };
                Some(vec![Effect::Status { level, text: text.to_string() }])
            }
            "eslint/exitCalled" => Some(vec![Effect::Message { level: 1, text: "the ESLint server shut itself down; this usually means a misconfigured ESLint setup".to_string() }]),
            // The log is in `fate-lsp-describe`; there is no channel to pop up.
            "eslint/showOutputChannel" => Some(vec![]),
            _ => None,
        }
    }

    /// Everything but "fix all" takes arguments out of a diagnostic and is
    /// reached through code actions.
    fn hides(&self, command: &str) -> bool {
        command != "eslint.applyAllFixes"
    }
}

/// The `workingDirectory` for `file` from the `eslint.workingDirectories`
/// list, the way the extension picks it: the longest listed directory that
/// contains the file; a `{mode}` entry stands until a directory matches,
/// and replaces whatever came before it.
/// ponytail: `{pattern}` entries (globs of directories) are not expanded;
/// add when someone's project uses one.
fn working_directory(entries: &Value, root: &Path, file: Option<&Path>) -> Option<Value> {
    let mut chosen: Option<Value> = None;
    for entry in entries.as_array()? {
        if entry["mode"].is_string() {
            chosen = Some(entry.clone());
            continue;
        }
        let Some(directory) = entry.as_str().or(entry["directory"].as_str()) else {
            continue;
        };
        // Relative to the workspace folder, and always ending in a separator.
        let directory = format!(
            "{}/",
            root.join(directory).to_string_lossy().trim_end_matches('/')
        );
        if !file.is_some_and(|f| f.to_string_lossy().starts_with(&directory)) {
            continue;
        }
        // The old spelling says when to change directory, the new one when not to.
        let stay = entry["!cwd"]
            .as_bool()
            .or(entry["changeProcessCWD"].as_bool().map(|change| !change))
            .unwrap_or(false);
        let longer = chosen.as_ref().is_none_or(|c| {
            c["directory"]
                .as_str()
                .is_none_or(|d| d.len() < directory.len())
        });
        if longer {
            chosen = Some(json!({"directory": directory, "!cwd": stay}));
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::by_name;

    #[test]
    fn eslint_settings_per_file() {
        let eslint = by_name(Some("eslint")).unwrap();
        let root = Path::new("/repo");
        let settings = |user: Value, file: &str| {
            let mut tree = json!({"eslint": user, "editor": {"tabSize": 2}});
            eslint.settings(&mut tree, root, Some(Path::new(file)));
            tree
        };
        // Nothing set: what the extension sends by default.
        assert_eq!(
            settings(Value::Null, "/repo/x.ts"),
            json!({
            "validate": "on", "packageManager": "npm", "useESLintClass": false, "useRealpaths": false,
            "experimental": {"useFlatConfig": false}, "codeActionOnSave": {"mode": "all"}, "format": false, "quiet": false,
            "bulkSuppression": {"enable": false, "severity": "info"}, "onIgnoredFiles": "off", "options": {}, "rulesCustomizations": [],
            "run": "onType", "problems": {"shortenToSingleLine": false}, "nodePath": null,
            "workspaceFolder": {"uri": "file:///repo", "name": "repo"},
            "codeAction": {"disableRuleComment": {"enable": true, "location": "separateLine", "commentStyle": "line"}, "showDocumentation": {"enable": true}}})
        );
        // The user's `eslint.*` keys, under the names the server uses.
        let set = settings(
            json!({"format": {"enable": true}, "enabled": false, "run": "onSave", "useFlatConfig": true,
            "codeActionsOnSave": {"mode": "problems", "rules": ["a"]}, "rules": {"customizations": [{"rule": "x", "severity": "off"}]}}),
            "/repo/x.ts",
        );
        assert_eq!(
            (
                &set["format"],
                &set["validate"],
                &set["run"],
                &set["useFlatConfig"]
            ),
            (&json!(true), &json!("off"), &json!("onSave"), &json!(true))
        );
        assert_eq!(
            set["codeActionOnSave"],
            json!({"mode": "problems", "rules": ["a"]})
        );
        assert_eq!(
            set["rulesCustomizations"],
            json!([{"rule": "x", "severity": "off"}])
        );
        // Working directories: the longest one holding the file, with a separator.
        let dirs = json!(["packages/a", {"directory": "packages/a/deep", "changeProcessCWD": true}, {"directory": "packages/b", "!cwd": true}]);
        let wd = |list: &Value, file: &str| {
            settings(json!({"workingDirectories": list}), file)["workingDirectory"].clone()
        };
        assert_eq!(
            wd(&dirs, "/repo/packages/a/deep/x.ts"),
            json!({"directory": "/repo/packages/a/deep/", "!cwd": false})
        );
        assert_eq!(
            wd(&dirs, "/repo/packages/a/x.ts"),
            json!({"directory": "/repo/packages/a/", "!cwd": false})
        );
        assert_eq!(
            wd(&dirs, "/repo/packages/b/x.ts"),
            json!({"directory": "/repo/packages/b/", "!cwd": true})
        );
        assert_eq!(wd(&dirs, "/repo/packages/abc/x.ts"), Value::Null); // not a prefix match on names
        // A mode stands unless a directory listed after it matches.
        assert_eq!(
            wd(&json!([{"mode": "auto"}, "packages/a"]), "/repo/other/x.ts"),
            json!({"mode": "auto"})
        );
        assert_eq!(
            wd(
                &json!([{"mode": "auto"}, "packages/a"]),
                "/repo/packages/a/x.ts"
            ),
            json!({"directory": "/repo/packages/a/", "!cwd": false})
        );
        assert_eq!(
            wd(
                &json!(["packages/a", {"mode": "auto"}]),
                "/repo/packages/a/x.ts"
            ),
            json!({"mode": "auto"})
        );
    }
}
