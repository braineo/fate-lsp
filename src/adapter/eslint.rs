//! ESLint (vscode-eslint-language-server): settings per file, its own
//! requests and notifications.

use super::{Adapter, Effect};
use serde_json::{Value, json};
use std::path::Path;

pub struct Eslint;

impl Adapter for Eslint {
    /// The server asks for everything (section "") and reads its settings
    /// from the top level, with the workspace folder and the working
    /// directory of the file added by the client.
    fn settings(&self, tree: &mut Value, root: &Path, file: Option<&Path>) {
        let Some(map) = tree.as_object_mut() else { return };
        // What the user wrote as `eslint.*`, the way VS Code spells it.
        if let Some(Value::Object(theirs)) = map.remove("eslint") {
            for (key, value) in theirs {
                map.insert(key, value);
            }
        }
        let uri = url::Url::from_file_path(root).map(String::from).unwrap_or_default();
        let name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        map.insert("workspaceFolder".into(), json!({"uri": uri, "name": name}));
        // Must be an explicit null: the server calls path functions on anything else.
        map.entry("nodePath").or_insert(Value::Null);
        // `eslint.workingDirectories` is a list for the workspace; the server
        // wants the one entry that applies to this file.
        if let Some(entries) = map.remove("workingDirectories") {
            if let Some(found) = working_directory(&entries, root, file) {
                map.insert("workingDirectory".into(), found);
            }
        }
    }

    fn request(&self, method: &str, params: &Value) -> Option<(Value, Vec<Effect>)> {
        let warn = |text: String| vec![Effect::Status { level: 2, text }];
        let file = || crate::digest::path_of(&params["source"]["uri"]).unwrap_or_default();
        Some(match method {
            "eslint/openDoc" => (json!({}), params["url"].as_str().map(|url| Effect::OpenUrl(url.to_string())).into_iter().collect()),
            // 4 is "approved": the library is the project's own, as with any other server here.
            "eslint/confirmESLintExecution" => (json!(4), vec![]),
            "eslint/noLibrary" => (json!({}), warn(format!("no eslint library found for {}", file()))),
            "eslint/noConfig" => (json!({}), warn(format!("no ESLint configuration for {}", file()))),
            "eslint/probeFailed" => (json!({}), warn(format!("ESLint is not set up for {}", file()))),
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
            "eslint/exitCalled" => Some(vec![Effect::Message { level: 1, text: "ESLint's library called process.exit; the server will stop".to_string() }]),
            _ => None,
        }
    }

    /// Everything but "fix all" takes arguments out of a diagnostic and is
    /// reached through code actions.
    fn hides(&self, command: &str) -> bool {
        command != "eslint.applyAllFixes"
    }
}

/// The `workingDirectory` the ESLint server is given for `file`, from the
/// `eslint.workingDirectories` list.
/// ponytail: `{pattern}` entries (globs of directories) are not expanded;
/// add when someone's project uses one.
fn working_directory(entries: &Value, root: &Path, file: Option<&Path>) -> Option<Value> {
    let mut best: Option<(usize, Value)> = None;
    for entry in entries.as_array()? {
        if entry["mode"].is_string() {
            return Some(json!({"mode": entry["mode"]}));
        }
        let Some(directory) = entry.as_str().or(entry["directory"].as_str()) else { continue };
        let directory = root.join(directory);
        if !file?.starts_with(&directory) {
            continue;
        }
        // VS Code changes the process directory unless told not to.
        let stay = entry["!cwd"].as_bool().or(entry["changeProcessCWD"].as_bool().map(|change| !change)).unwrap_or(false);
        let depth = directory.components().count();
        if best.as_ref().is_none_or(|(deepest, _)| depth > *deepest) {
            best = Some((depth, json!({"directory": directory, "!cwd": stay})));
        }
    }
    best.map(|(_, found)| found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::by_name;

    #[test]
    fn eslint_settings_per_file() {
        let eslint = by_name(Some("eslint")).unwrap();
        let root = Path::new("/repo");
        let mut tree = json!({"validate": "on", "format": false, "workingDirectory": {"mode": "location"},
            "eslint": {"format": true, "workingDirectories": ["packages/a", {"directory": "packages/a/deep", "changeProcessCWD": true}]}});
        eslint.settings(&mut tree, root, Some(Path::new("/repo/packages/a/deep/x.ts")));
        assert_eq!(tree, json!({"validate": "on", "format": true, "nodePath": null,
            "workspaceFolder": {"uri": "file:///repo", "name": "repo"},
            "workingDirectory": {"directory": "/repo/packages/a/deep", "!cwd": false}}));
        // A file outside every listed directory keeps the default.
        let mut tree = json!({"workingDirectory": {"mode": "location"}, "eslint": {"workingDirectories": ["packages/a"]}});
        eslint.settings(&mut tree, root, Some(Path::new("/repo/other/x.ts")));
        assert_eq!(tree["workingDirectory"], json!({"mode": "location"}));
        let mut tree = json!({"eslint": {"workingDirectories": [{"mode": "auto"}]}});
        eslint.settings(&mut tree, root, None);
        assert_eq!(tree["workingDirectory"], json!({"mode": "auto"}));
    }
}
