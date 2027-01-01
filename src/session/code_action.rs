//! Code actions: list, resolve, then edit, then command.

use serde_json::{Value, json};

use super::Session;
use super::apply_edit::Apply;
use super::language_features::Request;
use crate::caps::feature;
use crate::digest::{self, Response, Texts};
use crate::wire::ToEmacs;

impl Session {
    pub(super) fn list_actions(&mut self, responses: Vec<Response>, automatic: bool) -> Value {
        let actions: Vec<(usize, Value)> = responses
            .into_iter()
            .flat_map(|r| {
                let items = match r.result {
                    Value::Array(items) => items,
                    _ => vec![],
                };
                items.into_iter().map(move |action| (r.server, action))
            })
            .filter(|(_, action)| action["disabled"].is_null())
            .collect();
        let listed = actions
            .iter()
            .enumerate()
            .map(|(index, (server, a))| json!({"index": index, "title": a["title"], "kind": a["kind"], "preferred": a["isPreferred"] == true, "server": self.servers[*server].name}))
            .collect();
        // Those for the hint that a fix exists must not replace the
        // actions the user is choosing from: they are run by index.
        if !automatic {
            self.actions = actions;
        }
        listed
    }

    pub(super) fn execute_action(&mut self, id: u64, path: String, index: usize) {
        let Some((server, action)) = self.actions.get(index).cloned() else {
            return self.fail(id, "no such code action");
        };
        let lazy = action["edit"].is_null() && !action["command"].is_string();
        let resolves = self.servers[server]
            .caps
            .provides(feature("code-action"), "", "")
            .is_some_and(|(_, o)| o["resolveProvider"] == true);
        if lazy && resolves {
            let params = vec![action.clone()];
            let request = Request::CodeActionResolve {
                index,
                server,
                action,
            };
            self.send_to(server, id, request, path, params);
        } else {
            self.apply_action(id, path, server, &action);
        }
    }

    pub(super) fn apply_action(&mut self, id: u64, path: String, server: usize, action: &Value) {
        // A bare Command has its name in "command"; a CodeAction has an object there.
        let command = if action["command"].is_string() {
            action.clone()
        } else {
            action["command"].clone()
        };
        let edit = &action["edit"];
        if edit.is_null() {
            return self.run_command(id, path, server, &command);
        }
        let mut texts = Texts::new(&self.docs);
        if let Err(problem) = texts.check_current(edit) {
            return self.fail(id, problem);
        }
        let converted = digest::workspace_edit(&mut texts, edit, self.servers[server].utf8);
        self.next_apply += 1;
        self.applies.insert(
            self.next_apply,
            Apply::Action {
                id,
                path,
                server,
                command,
            },
        );
        self.send(ToEmacs::ApplyEdit {
            id: self.next_apply,
            label: action["title"]
                .as_str()
                .unwrap_or("code action")
                .to_string(),
            edit: converted,
        });
    }
}
