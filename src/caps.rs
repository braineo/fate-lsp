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
        false,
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
        false,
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

    /// Options for `feat` if this server provides it for a `language` document.
    pub fn provides(&self, feat: &Feature, language: &str) -> Option<(Source, &Value)> {
        let fixed = &self.fixed[feat.key];
        if !fixed.is_null() && fixed != &Value::Bool(false) {
            return Some((Source::Static, fixed));
        }
        self.dynamic
            .iter()
            .find(|(_, method, opts)| {
                method == feat.method && selector_matches(&opts["documentSelector"], language)
            })
            .map(|(_, _, opts)| (Source::Dynamic, opts))
    }

    /// 0 none, 1 full, 2 incremental.
    pub fn sync_kind(&self) -> u64 {
        let sync = &self.fixed["textDocumentSync"];
        sync.as_u64()
            .or_else(|| sync["change"].as_u64())
            .unwrap_or(0)
    }
}

// ponytail: only the `language` field of a filter is evaluated; a filter with
// just `pattern`/`scheme` is treated as matching. Evaluate globs when a server
// registers per-path selectors that matter.
fn selector_matches(selector: &Value, language: &str) -> bool {
    match selector.as_array() {
        None => true,
        Some(filters) => filters
            .iter()
            .any(|f| f["language"].as_str().map_or(true, |l| l == language)),
    }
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
            caps.provides(feature("hover"), "rust").map(|p| p.0),
            Some(Source::Static)
        );
        assert!(caps.provides(feature("rename"), "rust").is_none());
        assert!(caps.provides(feature(COMPLETION), "rust").is_none());

        caps.register(&json!({"registrations": [{"id": "1", "method": "textDocument/completion",
            "registerOptions": {"documentSelector": [{"language": "python"}], "triggerCharacters": ["."]}}]}));
        assert!(caps.provides(feature(COMPLETION), "rust").is_none());
        let (source, opts) = caps.provides(feature(COMPLETION), "python").unwrap();
        assert_eq!(
            (source, &opts["triggerCharacters"][0]),
            (Source::Dynamic, &json!("."))
        );

        caps.unregister(
            &json!({"unregisterations": [{"id": "1", "method": "textDocument/completion"}]}),
        );
        assert!(caps.provides(feature(COMPLETION), "python").is_none());
    }
}
