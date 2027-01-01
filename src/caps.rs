//! Capability registry: what each server provides, statically (from its
//! initialize result) or dynamically (client/registerCapability).

use serde::Deserialize;
use serde_json::Value;

/// Each feature is written once: its variant, its name for the user and
/// Emacs, its method, and its key in ServerCapabilities.
macro_rules! features {
    ($($variant:ident $name:literal $method:literal $key:literal)*) => {
        /// What fate-lsp supports of what a server can provide.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
        pub enum Feature {
            $(#[serde(rename = $name)] $variant,)*
        }

        impl Feature {
            pub const ALL: &[Feature] = &[$(Feature::$variant),*];

            pub fn name(self) -> &'static str {
                match self { $(Feature::$variant => $name),* }
            }

            pub fn method(self) -> &'static str {
                match self { $(Feature::$variant => $method),* }
            }

            /// Key in ServerCapabilities, or a path of them.
            pub fn key(self) -> &'static str {
                match self { $(Feature::$variant => $key),* }
            }
        }
    };
}

// Diagnostics that are pushed need no capability: the method and the key of
// `Diagnostics` are for those that must be asked for.
features! {
    Completion         "completion"          "textDocument/completion"            "completionProvider"
    Hover              "hover"               "textDocument/hover"                 "hoverProvider"
    SignatureHelp      "signature-help"      "textDocument/signatureHelp"         "signatureHelpProvider"
    Definition         "definition"          "textDocument/definition"            "definitionProvider"
    Declaration        "declaration"         "textDocument/declaration"           "declarationProvider"
    TypeDefinition     "type-definition"     "textDocument/typeDefinition"        "typeDefinitionProvider"
    Implementation     "implementation"      "textDocument/implementation"        "implementationProvider"
    References         "references"          "textDocument/references"            "referencesProvider"
    Rename             "rename"              "textDocument/rename"                "renameProvider"
    CodeAction         "code-action"         "textDocument/codeAction"            "codeActionProvider"
    Formatting         "formatting"          "textDocument/formatting"            "documentFormattingProvider"
    RangeFormatting    "range-formatting"    "textDocument/rangeFormatting"       "documentRangeFormattingProvider"
    DocumentSymbol     "document-symbol"     "textDocument/documentSymbol"        "documentSymbolProvider"
    WorkspaceSymbol    "workspace-symbol"    "workspace/symbol"                   "workspaceSymbolProvider"
    InlayHint          "inlay-hint"          "textDocument/inlayHint"             "inlayHintProvider"
    Diagnostics        "diagnostics"         "textDocument/diagnostic"            "diagnosticProvider"
    DocumentHighlight  "document-highlight"  "textDocument/documentHighlight"     "documentHighlightProvider"
    SemanticTokens     "semantic-tokens"     "textDocument/semanticTokens"        "semanticTokensProvider"
    CallHierarchy      "call-hierarchy"      "textDocument/prepareCallHierarchy"  "callHierarchyProvider"
    TypeHierarchy      "type-hierarchy"      "textDocument/prepareTypeHierarchy"  "typeHierarchyProvider"
    CodeLens           "code-lens"           "textDocument/codeLens"              "codeLensProvider"
    FoldingRange       "folding-range"       "textDocument/foldingRange"          "foldingRangeProvider"
    SelectionRange     "selection-range"     "textDocument/selectionRange"        "selectionRangeProvider"
    DocumentLink       "document-link"       "textDocument/documentLink"          "documentLinkProvider"
    OnTypeFormatting   "on-type-formatting"  "textDocument/onTypeFormatting"      "documentOnTypeFormattingProvider"
    WillSaveWaitUntil  "will-save-wait-until" "textDocument/willSaveWaitUntil"    "textDocumentSync/willSaveWaitUntil"
    WillRenameFiles    "will-rename-files"   "workspace/willRenameFiles"          "workspace/fileOperations/willRename"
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

    /// Options for `feature` if this server provides it for a `language` document at `path`.
    pub fn provides(
        &self,
        feature: Feature,
        language: &str,
        path: &str,
    ) -> Option<(Source, &Value)> {
        let fixed = feature
            .key()
            .split('/')
            .fold(&self.fixed, |options, key| &options[key]);
        if !fixed.is_null() && fixed != &Value::Bool(false) {
            return Some((Source::Static, fixed));
        }
        self.registered(feature.method(), language, path)
            .map(|options| (Source::Dynamic, options))
    }

    /// The options of all the registrations of a method that is not about one document.
    pub fn options_of(&self, fixed: &str, method: &str) -> impl Iterator<Item = &Value> {
        let registered = self.dynamic.iter().filter(move |(_, m, _)| m == method);
        self.fixed
            .pointer(fixed)
            .into_iter()
            .chain(registered.map(|(_, _, options)| options))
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

    /// What the server offers that fate-lsp does not support: names from its
    /// initialize result, and methods it registered.
    pub fn unsupported(&self) -> Vec<&str> {
        // Supported without being a `Feature`, or not an offer.
        const NOT_FEATURES: &[&str] = &[
            "executeCommandProvider",
            "experimental",
            "fileOperations", // listed one by one
            "didRename",
            "willRename",
            "workspace/didRenameFiles",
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
        let workspace = &self.fixed["workspace"];
        let fixed = [&self.fixed, workspace, &workspace["fileOperations"]]
            .into_iter()
            .filter_map(Value::as_object)
            .flatten()
            .filter(|(_, offer)| !offer.is_null() && *offer != false)
            .map(|(key, _)| key.as_str());
        let dynamic = self.dynamic.iter().map(|(_, method, _)| method.as_str());
        let mut out: Vec<&str> = fixed
            .chain(dynamic)
            .filter(|name| !NOT_FEATURES.contains(name))
            .filter(|name| {
                !Feature::ALL
                    .iter()
                    .any(|f| f.key() == *name || f.method() == *name)
            })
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

/// Whether the filters of a file operation take the file or folder at `path`.
pub fn operation_matches(options: &Value, path: &str, folder: bool) -> bool {
    options["filters"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|f| {
            let pattern = &f["pattern"];
            f["scheme"].as_str().is_none_or(|s| s == "file")
                && pattern["matches"]
                    .as_str()
                    .is_none_or(|m| m == if folder { "folder" } else { "file" })
                && pattern["glob"].as_str().is_some_and(|glob| {
                    glob_is_match(
                        &rooted(glob),
                        path,
                        pattern["options"]["ignoreCase"] == true,
                    )
                })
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
        None => rooted(glob),
    };
    glob_is_match(&full, path, false)
}

fn rooted(glob: &str) -> String {
    if glob.starts_with('/') {
        glob.to_string()
    } else {
        format!("**/{glob}")
    }
}

fn glob_is_match(glob: &str, path: &str, ignore_case: bool) -> bool {
    globset::GlobBuilder::new(glob)
        .literal_separator(true)
        .case_insensitive(ignore_case)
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
            caps.provides(Feature::Hover, "rust", "/a.rs").map(|p| p.0),
            Some(Source::Static)
        );
        assert!(caps.provides(Feature::Rename, "rust", "/a.rs").is_none());
        assert!(
            caps.provides(Feature::Completion, "rust", "/a.rs")
                .is_none()
        );

        caps.register(&json!({"registrations": [{"id": "1", "method": "textDocument/completion",
            "registerOptions": {"documentSelector": [{"language": "python"}], "triggerCharacters": ["."]}}]}));
        assert!(
            caps.provides(Feature::Completion, "rust", "/a.rs")
                .is_none()
        );
        let (source, opts) = caps
            .provides(Feature::Completion, "python", "/a.py")
            .unwrap();
        assert_eq!(
            (source, &opts["triggerCharacters"][0]),
            (Source::Dynamic, &json!("."))
        );

        caps.unregister(
            &json!({"unregisterations": [{"id": "1", "method": "textDocument/completion"}]}),
        );
        assert!(
            caps.provides(Feature::Completion, "python", "/a.py")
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
            fixed: json!({"hoverProvider": true, "textDocumentSync": 2, "codeLensProvider": {}, "linkedEditingRangeProvider": {}, "colorProvider": false,
                "workspace": {"workspaceFolders": {"supported": true}, "fileOperations": {"willRename": {}, "didRename": {}, "didCreate": {}}}}),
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
                "didCreate",
                "linkedEditingRangeProvider",
                "textDocument/foldingRanges"
            ]
        );
    }

    #[test]
    fn options_inside_others_and_files_renamed() {
        let filter = json!({"filters": [{"scheme": "file", "pattern": {"glob": "**/*.rs", "matches": "file"}}]});
        let caps = Capabilities {
            fixed: json!({"textDocumentSync": {"willSaveWaitUntil": true},
                "workspace": {"fileOperations": {"willRename": filter}}}),
            dynamic: vec![],
        };
        let source = |feature| caps.provides(feature, "rust", "/a.rs").map(|p| p.0);
        assert_eq!(source(Feature::WillSaveWaitUntil), Some(Source::Static));
        assert_eq!(source(Feature::WillRenameFiles), Some(Source::Static));
        let plain = Capabilities {
            fixed: json!({"textDocumentSync": 2}),
            dynamic: vec![],
        };
        assert!(
            plain
                .provides(Feature::WillSaveWaitUntil, "rust", "/a.rs")
                .is_none()
        );
        assert!(operation_matches(&filter, "/p/src/a.rs", false));
        assert!(!operation_matches(&filter, "/p/src/a.rs", true));
        assert!(!operation_matches(&filter, "/p/src/a.toml", false));
        assert!(!operation_matches(&filter, "/p/src/A.RS", false));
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
