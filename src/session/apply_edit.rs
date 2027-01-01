//! workspace/applyEdit, and the edits of code actions.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::Session;
use crate::digest::{self, Texts};
use crate::wire::ToEmacs;

/// An edit Emacs has been asked to apply, and what happens once it answers.
pub(super) enum Apply {
    /// The server asked with workspace/applyEdit and wants to know the outcome.
    ServerRequest { server: usize, request: Value },
    /// A code action's edit; its command, if any, runs afterwards.
    Action {
        id: u64,
        path: String,
        server: usize,
        command: Value,
    },
}

pub(super) type Applies = HashMap<u64, Apply>;

impl Session {
    /// workspace/applyEdit: the answer goes back once Emacs has tried.
    pub(super) fn server_apply_edit(&mut self, server: usize, request: &Value, params: &Value) {
        if Texts::new(&self.docs)
            .check_current(&params["edit"])
            .is_err()
        {
            return self.servers[server].respond(
                request,
                Ok(json!({"applied": false, "failureReason": "document changed"})),
            );
        }
        let edit = digest::workspace_edit(
            &mut Texts::new(&self.docs),
            &params["edit"],
            self.servers[server].utf8,
        );
        self.next_apply += 1;
        self.applies.insert(
            self.next_apply,
            Apply::ServerRequest {
                server,
                request: request.clone(),
            },
        );
        self.send(ToEmacs::ApplyEdit {
            id: self.next_apply,
            label: params["label"]
                .as_str()
                .unwrap_or(&self.servers[server].name)
                .to_string(),
            edit,
        });
    }

    pub(super) fn applied(&mut self, apply: u64, ok: bool) {
        match self.applies.remove(&apply) {
            Some(Apply::ServerRequest { server, request }) => {
                self.servers[server].respond(&request, Ok(json!({"applied": ok})));
            }
            Some(Apply::Action { id, .. }) if !ok => self.fail(id, "the edit could not be applied"),
            Some(Apply::Action {
                id,
                path,
                server,
                command,
            }) => self.run_command(id, path, server, &command),
            None => {}
        }
    }
}
