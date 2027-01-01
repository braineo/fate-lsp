//! rust-analyzer: its own requests as user commands, and its status.
//! Request names as in the VS Code extension rust-lang.rust-analyzer
//! 0.3.3130; answers as rust-analyzer 1.102.0-nightly gives them.

use super::{Adapter, Effect, Target, UserCommand};
use serde_json::{Value, json};

pub struct RustAnalyzer;

const RUST_COMMANDS: &[UserCommand] = &[
    UserCommand {
        id: "rust-analyzer.run",
        title: "Run a test or binary here",
        needs: "position",
    },
    UserCommand {
        id: "rust-analyzer.expandMacro",
        title: "Expand macro recursively",
        needs: "position",
    },
    UserCommand {
        id: "rust-analyzer.openDocs",
        title: "Open documentation for the symbol",
        needs: "position",
    },
    UserCommand {
        id: "rust-analyzer.parentModule",
        title: "Go to parent module",
        needs: "position",
    },
    UserCommand {
        id: "rust-analyzer.openCargoToml",
        title: "Open Cargo.toml",
        needs: "nothing",
    },
    UserCommand {
        id: "rust-analyzer.analyzerStatus",
        title: "Show status",
        needs: "nothing",
    },
    UserCommand {
        id: "rust-analyzer.reloadWorkspace",
        title: "Reload workspace",
        needs: "nothing",
    },
    UserCommand {
        id: "rust-analyzer.rebuildProcMacros",
        title: "Rebuild proc macros and build scripts",
        needs: "nothing",
    },
];

impl Adapter for RustAnalyzer {
    fn capabilities(&self) -> Value {
        // It gives code lenses only for the commands named here. Debugging
        // needs a debugger client, so that one is not.
        json!({"serverStatusNotification": true,
            "commands": {"commands": ["rust-analyzer.runSingle", "rust-analyzer.showReferences"]}})
    }

    // Arguments as `command` in rust-analyzer's `lsp/to_proto.rs` makes them
    // (ra_ap_rust-analyzer 0.0.374).
    fn client_command(&self, id: &str, arguments: &Value) -> Option<Vec<Effect>> {
        match id {
            "rust-analyzer.runSingle" => Some(runnable(&arguments[0])?.1),
            "rust-analyzer.showReferences" => Some(vec![Effect::Goto(arguments[2].clone())]),
            _ => None,
        }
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
            "rust-analyzer.run" => ("experimental/runnables", at),
            "rust-analyzer.expandMacro" => ("rust-analyzer/expandMacro", at),
            "rust-analyzer.openDocs" => ("experimental/externalDocs", at),
            "rust-analyzer.parentModule" => ("experimental/parentModule", at),
            "rust-analyzer.openCargoToml" => (
                "experimental/openCargoToml",
                json!({"textDocument": document}),
            ),
            "rust-analyzer.analyzerStatus" => (
                "rust-analyzer/analyzerStatus",
                json!({"textDocument": document}),
            ),
            "rust-analyzer.reloadWorkspace" => ("rust-analyzer/reloadWorkspace", Value::Null),
            "rust-analyzer.rebuildProcMacros" => ("rust-analyzer/rebuildProcMacros", Value::Null),
            _ => return None,
        })
    }

    fn result(&self, id: &str, value: &Value) -> Vec<Effect> {
        let nothing = |what: &str| {
            vec![Effect::Message {
                level: 3,
                text: what.to_string(),
            }]
        };
        match id {
            "rust-analyzer.run" => {
                let choices: Vec<_> = value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(runnable)
                    .collect();
                if choices.is_empty() {
                    nothing("nothing to run here")
                } else {
                    vec![Effect::Ask {
                        question: "Run".to_string(),
                        choices,
                    }]
                }
            }
            "rust-analyzer.expandMacro" => match value["expansion"].as_str() {
                Some(text) => vec![Effect::ShowText {
                    title: format!("{} expanded", value["name"].as_str().unwrap_or("macro")),
                    text: text.to_string(),
                    language: "rust",
                }],
                None => nothing("no macro at point"),
            },
            // A URL, or {web, local} from newer servers.
            "rust-analyzer.openDocs" => match value
                .as_str()
                .or(value["web"].as_str())
                .or(value["local"].as_str())
            {
                Some(url) => vec![Effect::OpenUrl(url.to_string())],
                None => nothing("no documentation for the symbol at point"),
            },
            "rust-analyzer.parentModule" | "rust-analyzer.openCargoToml" if !value.is_null() => {
                vec![Effect::Goto(value.clone())]
            }
            "rust-analyzer.parentModule" => nothing("no parent module"),
            "rust-analyzer.openCargoToml" => nothing("no Cargo.toml for this file"),
            "rust-analyzer.analyzerStatus" => vec![Effect::ShowText {
                title: "rust-analyzer status".to_string(),
                text: value.as_str().unwrap_or_default().to_string(),
                language: "",
            }],
            _ => vec![],
        }
    }
}

/// One entry of `experimental/runnables` as a choice that runs it.
fn runnable(item: &Value) -> Option<(String, Vec<Effect>)> {
    let args = &item["args"];
    let strings = |v: &Value| {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s.as_str().map(String::from))
            .collect::<Vec<_>>()
    };
    let (program, arguments) = match item["kind"].as_str()? {
        "cargo" => {
            let mut all = strings(&args["cargoArgs"]);
            all.extend(strings(&args["cargoExtraArgs"])); // older servers
            let executable = strings(&args["executableArgs"]);
            if !executable.is_empty() {
                all.push("--".to_string());
                all.extend(executable);
            }
            (
                args["overrideCargo"]
                    .as_str()
                    .unwrap_or("cargo")
                    .to_string(),
                all,
            )
        }
        "shell" => (
            args["program"].as_str()?.to_string(),
            strings(&args["args"]),
        ),
        _ => return None,
    };
    let cwd = args["cwd"]
        .as_str()
        .or(args["workspaceRoot"].as_str())?
        .to_string();
    let env = args["environment"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
        .collect();
    Some((
        item["label"].as_str()?.to_string(),
        vec![Effect::Run {
            program,
            args: arguments,
            cwd,
            env,
        }],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runnables_become_choices() {
        let answer = json!([
            {"label": "test tests::adds", "kind": "cargo", "args": {"cwd": "/p", "workspaceRoot": "/p",
                "cargoArgs": ["test", "--package", "p", "--bin", "p"], "executableArgs": ["tests::adds", "--exact"], "environment": {"RUSTC_TOOLCHAIN": "x"}}},
            {"label": "cargo check -p p", "kind": "cargo", "args": {"workspaceRoot": "/p", "cargoArgs": ["check", "-p", "p"], "cargoExtraArgs": ["--quiet"], "executableArgs": []}},
            {"label": "unknown kind", "kind": "other", "args": {}}]);
        let run = |args: &[&str], env: &[(&str, &str)]| {
            vec![Effect::Run {
                program: "cargo".into(),
                args: args.iter().map(std::string::ToString::to_string).collect(),
                cwd: "/p".into(),
                env: env
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            }]
        };
        assert_eq!(
            RustAnalyzer.result("rust-analyzer.run", &answer),
            vec![Effect::Ask {
                question: "Run".into(),
                choices: vec![
                    (
                        "test tests::adds".into(),
                        run(
                            &[
                                "test",
                                "--package",
                                "p",
                                "--bin",
                                "p",
                                "--",
                                "tests::adds",
                                "--exact"
                            ],
                            &[("RUSTC_TOOLCHAIN", "x")]
                        )
                    ),
                    (
                        "cargo check -p p".into(),
                        run(&["check", "-p", "p", "--quiet"], &[])
                    )
                ]
            }]
        );
        assert!(matches!(
            RustAnalyzer.result("rust-analyzer.run", &json!([]))[..],
            [Effect::Message { .. }]
        ));
    }

    #[test]
    fn lenses_run_and_list() {
        let runnable = json!({"label": "test a", "kind": "cargo",
            "args": {"workspaceRoot": "/p", "cargoArgs": ["test"], "executableArgs": ["a"]}});
        let run = RustAnalyzer.client_command("rust-analyzer.runSingle", &json!([runnable]));
        assert!(
            matches!(&run.unwrap()[..], [Effect::Run { args, .. }] if args[..] == ["test", "--", "a"])
        );
        let places = json!([{"uri": "file:///a.rs"}]);
        assert_eq!(
            RustAnalyzer.client_command(
                "rust-analyzer.showReferences",
                &json!(["file:///b.rs", {}, places])
            ),
            Some(vec![Effect::Goto(places)])
        );
        assert!(RustAnalyzer.client_command("other", &json!([])).is_none());
        assert!(
            RustAnalyzer
                .client_command("rust-analyzer.runSingle", &json!([]))
                .is_none()
        );
    }
}
