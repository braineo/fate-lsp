//! workspace/executeCommand.

use serde_json::{Value, json};

use super::Session;
use super::language_features::Request;
use crate::wire::Pos;

impl Session {
    /// A command from the buffer's list, run by the user.
    pub(super) fn run_user_command(
        &mut self,
        id: u64,
        path: String,
        name: String,
        start: Option<Pos>,
    ) {
        use crate::config::Arguments;
        let doc = &self.docs[&path];
        let Some(info) = self.commands(doc).into_iter().find(|c| c.id == name) else {
            return self.fail(id, format!("no server offers the command `{name}` here"));
        };
        let Some(server) = doc
            .servers
            .iter()
            .copied()
            .find(|s| self.servers[*s].name == info.server)
        else {
            return;
        };
        // An adapter's command is a request of the server's own.
        let (line, character) = doc.to_lsp(start.unwrap_or((0, 0)), self.servers[server].utf8);
        let target = crate::adapter::Target {
            uri: doc.uri.as_str(),
            start: json!({"line": line, "character": character}),
        };
        if let Some((method, params)) = self.servers[server].adapter.run(&name, &target) {
            let request = Request::Custom {
                method,
                server,
                command: name,
            };
            return self.send_to(server, id, request, path, vec![params]);
        }
        let shape = self.servers[server]
            .config
            .commands
            .get(&name)
            .map_or_default(|c| c.arguments);
        let arguments = match shape {
            Arguments::None => json!([]),
            Arguments::Uri => json!([doc.uri.as_str()]),
            Arguments::Path => json!([doc.path]),
            Arguments::Document => json!([{"uri": doc.uri.as_str(), "version": doc.version}]),
            Arguments::TextDocument => json!([{"textDocument": {"uri": doc.uri.as_str()}}]),
        };
        // Run by the user, so text it answers with is for the user to read.
        let params = json!({"command": name, "arguments": arguments});
        let request = Request::ExecuteCommand {
            command: name,
            title: Some(info.title),
        };
        self.send_to(server, id, request, path, vec![params]);
    }

    pub(super) fn run_command(&mut self, id: u64, path: String, server: usize, command: &Value) {
        if command.is_null() {
            return self.finish(id, json!(true));
        }
        let name = command["command"].as_str().unwrap_or_default();
        let arguments = &command["arguments"];
        let effects = match name {
            // A lens that only says something, such as "0 references".
            "" => Some(vec![]),
            // VS Code's own, which typescript-language-server names.
            "editor.action.showReferences" => {
                Some(vec![crate::adapter::Effect::Goto(arguments[2].clone())])
            }
            _ => self.servers[server].adapter.client_command(name, arguments),
        };
        if let Some(effects) = effects {
            self.effects(server, effects);
            return self.finish(id, json!(true));
        }
        let params = json!({"command": name, "arguments": arguments});
        let request = Request::ExecuteCommand {
            command: name.into(),
            title: None,
        };
        self.send_to(server, id, request, path, vec![params]);
    }
}
