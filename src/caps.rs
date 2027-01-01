//! Capability registry: what each server provides, statically (from its
//! initialize result) or dynamically (client/registerCapability).

use serde_json::Value;

pub struct Feature {
    pub name: &'static str,
    pub method: &'static str,
    /// Key in ServerCapabilities.
    pub key: &'static str,
    /// Whether fate-lsp itself implements the feature yet.
    pub implemented: bool,
}

const fn f(
    name: &'static str,
    method: &'static str,
    key: &'static str,
    implemented: bool,
) -> Feature {
    Feature {
        name,
        method,
        key,
        implemented,
    }
}

pub const COMPLETION: &str = "completion";
/// Pushed diagnostics need no capability, but can still be filtered per language.
pub const DIAGNOSTICS: &str = "diagnostics";
/// Diagnostics the client must ask for. Filtered under the name `diagnostics`.
pub const PULL_DIAGNOSTICS: &str = "pull-diagnostics";

pub const FEATURES: &[Feature] = &[
    f(
        COMPLETION,
        "textDocument/completion",
        "completionProvider",
        true,
    ),
    f("hover", "textDocument/hover", "hoverProvider", true),
    f(
        "signature-help",
        "textDocument/signatureHelp",
        "signatureHelpProvider",
        true,
    ),
    f(
        "definition",
        "textDocument/definition",
        "definitionProvider",
        true,
    ),
    f(
        "declaration",
        "textDocument/declaration",
        "declarationProvider",
        true,
    ),
    f(
        "type-definition",
        "textDocument/typeDefinition",
        "typeDefinitionProvider",
        true,
    ),
    f(
        "implementation",
        "textDocument/implementation",
        "implementationProvider",
        true,
    ),
    f(
        "references",
        "textDocument/references",
        "referencesProvider",
        true,
    ),
    f("rename", "textDocument/rename", "renameProvider", true),
    f(
        "code-action",
        "textDocument/codeAction",
        "codeActionProvider",
        true,
    ),
    f(
        "formatting",
        "textDocument/formatting",
        "documentFormattingProvider",
        true,
    ),
    f(
        "range-formatting",
        "textDocument/rangeFormatting",
        "documentRangeFormattingProvider",
        true,
    ),
    f(
        "document-symbol",
        "textDocument/documentSymbol",
        "documentSymbolProvider",
        true,
    ),
    f(
        "workspace-symbol",
        "workspace/symbol",
        "workspaceSymbolProvider",
        true,
    ),
    f(
        "inlay-hint",
        "textDocument/inlayHint",
        "inlayHintProvider",
        true,
    ),
    f(
        PULL_DIAGNOSTICS,
        "textDocument/diagnostic",
        "diagnosticProvider",
        true,
    ),
    f(
        "document-highlight",
        "textDocument/documentHighlight",
        "documentHighlightProvider",
        true,
    ),
    f(
        "semantic-tokens",
        "textDocument/semanticTokens",
        "semanticTokensProvider",
        true,
    ),
    f(
        "code-lens",
        "textDocument/codeLens",
        "codeLensProvider",
        false,
    ),
    f(
        "folding-range",
        "textDocument/foldingRange",
        "foldingRangeProvider",
        false,
    ),
    f(
        "call-hierarchy",
        "textDocument/prepareCallHierarchy",
        "callHierarchyProvider",
        true,
    ),
];

pub fn feature(name: &str) -> &'static Feature {
    FEATURES
        .iter()
        .find(|f| f.name == name)
        .expect("known feature")
}

#[derive(Default)]
pub struct Capabilities {
    /// ServerCapabilities from the initialize result.
    pub fixed: Value,
    /// Live registrations: (id, method, registerOptions).
    pub dynamic: Vec<(String, String, Value)>,
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Source {
    Static,
    Dynamic,
}

impl Capabilities {
    pub fn register(&mut self, params: &Value) {
        for r in params["registrations"].as_array().into_iter().flatten() {
            if let (Some(id), Some(method)) = (r["id"].as_str(), r["method"].as_str()) {
                self.dynamic
                    .push((id.into(), method.into(), r["registerOptions"].clone()));
            }
        }
    }

    pub fn unregister(&mut self, params: &Value) {
        // The spec really spells this key "unregisterations".
        for u in params["unregisterations"].as_array().into_iter().flatten() {
            self.dynamic
                .retain(|(id, _, _)| Some(id.as_str()) != u["id"].as_str());
        }
    }

    /// Options for `feat` if this server provides it for a `language` document at `path`.
    pub fn provides(&self, feat: &Feature, language: &str, path: &str) -> Option<(Source, &Value)> {
        let fixed = &self.fixed[feat.key];
        if !fixed.is_null() && fixed != &Value::Bool(false) {
            return Some((Source::Static, fixed));
        }
        self.registered(feat.method, language, path)
            .map(|options| (Source::Dynamic, options))
    }

    /// The options `method` was registered with for a `language` document at `path`.
    fn registered(&self, method: &str, language: &str, path: &str) -> Option<&Value> {
        self.dynamic
            .iter()
            .find(|(_, registered, options)| {
                registered == method
                    && selector_matches(&options["documentSelector"], language, path)
            })
            .map(|(_, _, options)| options)
    }

    /// What the server offers that fate-lsp knows nothing of: names from its
    /// initialize result, and methods it registered. What is in `FEATURES`
    /// has a line of its own in the report.
    pub fn unsupported(&self) -> Vec<&str> {
        // Used elsewhere, or not an offer.
        const KNOWN: &[&str] = &[
            "executeCommandProvider",
            "experimental",
            "positionEncoding",
            "textDocumentSync",
            "textDocument/didChange",
            "textDocument/didClose",
            "textDocument/didOpen",
            "textDocument/didSave",
            "workspace",
            "workspaceFolders",
            "workspace/didChangeConfiguration", // sent to every server
            "workspace/didChangeWatchedFiles",
            "workspace/executeCommand",
        ];
        let fixed = [&self.fixed, &self.fixed["workspace"]]
            .into_iter()
            .filter_map(Value::as_object)
            .flatten()
            .filter(|(_, offer)| !offer.is_null() && *offer != false)
            .map(|(key, _)| key.as_str());
        let dynamic = self.dynamic.iter().map(|(_, method, _)| method.as_str());
        let mut out: Vec<&str> = fixed
            .chain(dynamic)
            .filter(|name| !KNOWN.contains(name))
            .filter(|name| !FEATURES.iter().any(|f| f.key == *name || f.method == *name))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// 0 none, 1 full, 2 incremental.
    pub fn sync_kind(&self, language: &str, path: &str) -> u64 {
        let sync = &self.fixed["textDocumentSync"];
        sync.as_u64()
            .or_else(|| sync["change"].as_u64())
            .or_else(|| {
                self.registered("textDocument/didChange", language, path)?["syncKind"].as_u64()
            })
            .unwrap_or(0)
    }

    /// Whether the server is told of a save, and then whether with the text.
    pub fn did_save(&self, language: &str, path: &str) -> Option<bool> {
        let sync = &self.fixed["textDocumentSync"];
        let save = &sync["save"];
        // A server that only says how it is told of changes is told, as by VS Code.
        if save == true || save.is_object() || sync.as_u64().is_some_and(|kind| kind != 0) {
            return Some(save["includeText"] == true);
        }
        self.registered("textDocument/didSave", language, path)
            .map(|options| options["includeText"] == true)
    }
}

/// Whether a document selector takes a document of `language` at `path`.
/// Every field a filter gives must fit: its language, its scheme (documents
/// are files) and its glob. An empty `path` stands for no document in
/// particular and fits any glob.
fn selector_matches(selector: &Value, language: &str, path: &str) -> bool {
    let Some(filters) = selector.as_array() else {
        return true;
    };
    filters.iter().any(|f| {
        f["language"]
            .as_str()
            .is_none_or(|l| language.is_empty() || l == language)
            && f["scheme"].as_str().is_none_or(|s| s == "file")
            && (f["pattern"].is_null() || path.is_empty() || glob_matches(&f["pattern"], path))
    })
}

/// A glob as VS Code reads it: a string, or a pattern under a base URI.
/// Without a directory in it, it is matched against the file's name.
fn glob_matches(pattern: &Value, path: &str) -> bool {
    let (base, glob) = match pattern.as_str() {
        Some(glob) => (None, glob),
        None => (
            crate::results::path_of(&pattern["baseUri"]["uri"])
                .or_else(|| crate::results::path_of(&pattern["baseUri"])),
            pattern["pattern"].as_str().unwrap_or_default(),
        ),
    };
    let full = match base {
        Some(base) => format!("{}/{glob}", globset::escape(base.trim_end_matches('/'))),
        None if glob.starts_with('/') => glob.to_string(),
        None => format!("**/{glob}"),
    };
    globset::GlobBuilder::new(&full)
        .literal_separator(true)
        .build()
        .is_ok_and(|g| g.compile_matcher().is_match(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn static_and_dynamic_providers() {
        let mut caps = Capabilities {
            fixed: json!({"hoverProvider": true, "renameProvider": false}),
            dynamic: vec![],
        };
        assert_eq!(
            caps.provides(feature("hover"), "rust", "/a.rs")
                .map(|p| p.0),
            Some(Source::Static)
        );
        assert!(caps.provides(feature("rename"), "rust", "/a.rs").is_none());
        assert!(
            caps.provides(feature(COMPLETION), "rust", "/a.rs")
                .is_none()
        );

        caps.register(&json!({"registrations": [{"id": "1", "method": "textDocument/completion",
            "registerOptions": {"documentSelector": [{"language": "python"}], "triggerCharacters": ["."]}}]}));
        assert!(
            caps.provides(feature(COMPLETION), "rust", "/a.rs")
                .is_none()
        );
        let (source, opts) = caps
            .provides(feature(COMPLETION), "python", "/a.py")
            .unwrap();
        assert_eq!(
            (source, &opts["triggerCharacters"][0]),
            (Source::Dynamic, &json!("."))
        );

        caps.unregister(
            &json!({"unregisterations": [{"id": "1", "method": "textDocument/completion"}]}),
        );
        assert!(
            caps.provides(feature(COMPLETION), "python", "/a.py")
                .is_none()
        );
    }

    #[test]
    fn who_is_told_of_a_save() {
        let told = |sync: Value, dynamic: Value| {
            let mut caps = Capabilities {
                fixed: json!({"textDocumentSync": sync}),
                dynamic: vec![],
            };
            caps.register(&json!({"registrations": [dynamic]}));
            caps.did_save("rust", "/a.rs")
        };
        let registered = |options: Value| json!({"id": "s", "method": "textDocument/didSave", "registerOptions": options});
        assert_eq!(told(json!({"change": 2}), Value::Null), None);
        assert_eq!(told(json!({"save": false}), Value::Null), None);
        assert_eq!(told(json!({"save": true}), Value::Null), Some(false));
        assert_eq!(
            told(json!({"save": {"includeText": true}}), Value::Null),
            Some(true)
        );
        assert_eq!(told(json!(2), Value::Null), Some(false));
        assert_eq!(told(json!(0), Value::Null), None);
        // As rust-analyzer, once it has read the settings.
        let sync = json!({"openClose": true, "change": 2});
        let rust = json!({"documentSelector": [{"language": "rust"}], "includeText": false});
        assert_eq!(told(sync.clone(), registered(rust)), Some(false));
        let toml = json!({"documentSelector": [{"pattern": "**/Cargo.toml"}]});
        assert_eq!(told(sync, registered(toml)), None);
    }

    #[test]
    fn offers_nobody_takes() {
        let caps = Capabilities {
            fixed: json!({"hoverProvider": true, "textDocumentSync": 2, "documentLinkProvider": {}, "colorProvider": false,
                "workspace": {"workspaceFolders": {"supported": true}, "fileOperations": {"willRename": {}}}}),
            dynamic: [
                "textDocument/foldingRanges",
                "textDocument/hover",
                "textDocument/foldingRanges",
            ]
            .map(|method| ("id".into(), method.into(), Value::Null))
            .into(),
        };
        assert_eq!(
            caps.unsupported(),
            [
                "documentLinkProvider",
                "fileOperations",
                "textDocument/foldingRanges"
            ]
        );
    }

    #[test]
    fn selectors_with_globs_and_schemes() {
        let fits =
            |filter: Value, path: &str| selector_matches(&json!([filter]), "typescript", path);
        // A name alone is matched against the file's name, anywhere.
        assert!(fits(json!({"pattern": "*.ts"}), "/p/src/a.ts"));
        assert!(!fits(json!({"pattern": "*.ts"}), "/p/src/a.tsx"));
        assert!(fits(json!({"pattern": "**/*.{ts,tsx}"}), "/p/src/a.tsx"));
        assert!(fits(json!({"pattern": "src/*.ts"}), "/p/src/a.ts"));
        assert!(!fits(json!({"pattern": "src/*.ts"}), "/p/lib/a.ts"));
        // Every field of a filter must fit.
        assert!(!fits(
            json!({"language": "python", "pattern": "*.ts"}),
            "/p/a.ts"
        ));
        assert!(!fits(json!({"scheme": "untitled"}), "/p/a.ts"));
        assert!(fits(
            json!({"scheme": "file", "language": "typescript"}),
            "/p/a.ts"
        ));
        // A pattern under a base, as a URI or a workspace folder.
        let under = |base: Value| json!({"pattern": {"baseUri": base, "pattern": "**/*.ts"}});
        assert!(fits(under(json!("file:///p/src")), "/p/src/x/a.ts"));
        assert!(!fits(
            under(json!({"uri": "file:///p/src", "name": "src"})),
            "/p/lib/a.ts"
        ));
        // No document in particular: a glob does not rule the server out.
        assert!(fits(json!({"pattern": "*.py"}), ""));
    }
}
