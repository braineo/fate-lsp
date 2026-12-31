//! rust-analyzer: its own requests as user commands, and its status.

use super::{Adapter, Effect, Target, UserCommand};
use serde_json::{Value, json};

pub struct RustAnalyzer;

const RUST_COMMANDS: &[UserCommand] = &[
    UserCommand { id: "rust-analyzer.expandMacro", title: "Expand macro recursively", needs: "position" },
    UserCommand { id: "rust-analyzer.openDocs", title: "Open documentation for the symbol", needs: "position" },
    UserCommand { id: "rust-analyzer.parentModule", title: "Go to parent module", needs: "position" },
    UserCommand { id: "rust-analyzer.openCargoToml", title: "Open Cargo.toml", needs: "nothing" },
    UserCommand { id: "rust-analyzer.analyzerStatus", title: "Show status", needs: "nothing" },
    UserCommand { id: "rust-analyzer.reloadWorkspace", title: "Reload workspace", needs: "nothing" },
    UserCommand { id: "rust-analyzer.rebuildProcMacros", title: "Rebuild proc macros and build scripts", needs: "nothing" },
];

impl Adapter for RustAnalyzer {
    fn capabilities(&self) -> Value {
        json!({"serverStatusNotification": true})
    }

    fn notification(&self, method: &str, params: &Value) -> Option<Vec<Effect>> {
        if method != "experimental/serverStatus" {
            return None;
        }
        let level = match params["health"].as_str() {
            Some("error") => 1,
            Some("warning") => 2,
            _ => 3,
        };
        let text = match (params["message"].as_str(), params["quiescent"] == false) {
            (Some(message), _) => message.to_string(),
            (None, true) => "loading".to_string(),
            (None, false) => String::new(),
        };
        Some(vec![Effect::Status { level, text }])
    }

    fn commands(&self) -> &'static [UserCommand] {
        RUST_COMMANDS
    }

    fn run(&self, id: &str, target: &Target) -> Option<(&'static str, Value)> {
        let document = json!({"uri": target.uri});
        let at = json!({"textDocument": document, "position": target.start});
        Some(match id {
            "rust-analyzer.expandMacro" => ("rust-analyzer/expandMacro", at),
            "rust-analyzer.openDocs" => ("experimental/externalDocs", at),
            "rust-analyzer.parentModule" => ("experimental/parentModule", at),
            "rust-analyzer.openCargoToml" => ("experimental/openCargoToml", json!({"textDocument": document})),
            "rust-analyzer.analyzerStatus" => ("rust-analyzer/analyzerStatus", json!({"textDocument": document})),
            "rust-analyzer.reloadWorkspace" => ("rust-analyzer/reloadWorkspace", Value::Null),
            "rust-analyzer.rebuildProcMacros" => ("rust-analyzer/rebuildProcMacros", Value::Null),
            _ => return None,
        })
    }

    fn result(&self, id: &str, value: &Value) -> Vec<Effect> {
        let nothing = |what: &str| vec![Effect::Message { level: 3, text: what.to_string() }];
        match id {
            "rust-analyzer.expandMacro" => match value["expansion"].as_str() {
                Some(text) => vec![Effect::ShowText { title: format!("{} expanded", value["name"].as_str().unwrap_or("macro")), text: text.to_string(), language: "rust" }],
                None => nothing("no macro at point"),
            },
            // A URL, or {web, local} from newer servers.
            "rust-analyzer.openDocs" => match value.as_str().or(value["web"].as_str()).or(value["local"].as_str()) {
                Some(url) => vec![Effect::OpenUrl(url.to_string())],
                None => nothing("no documentation for the symbol at point"),
            },
            "rust-analyzer.parentModule" | "rust-analyzer.openCargoToml" if !value.is_null() => vec![Effect::Goto(value.clone())],
            "rust-analyzer.parentModule" => nothing("no parent module"),
            "rust-analyzer.openCargoToml" => nothing("no Cargo.toml for this file"),
            "rust-analyzer.analyzerStatus" => vec![Effect::ShowText { title: "rust-analyzer status".to_string(), text: value.as_str().unwrap_or_default().to_string(), language: "" }],
            _ => vec![],
        }
    }
}
