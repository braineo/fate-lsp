//! What the servers of a document provide, and telling Emacs.

use serde_json::Value;

use super::Session;
use crate::caps::{Feature, Source};
use crate::document::Document;
use crate::server::State;
use crate::wire::{ServerInfo, ToEmacs};

impl Session {
    /// Servers that provide `feature` for this document right now, in priority order.
    pub(super) fn providers(
        &self,
        doc: &Document,
        feature: Feature,
    ) -> Vec<(usize, Source, Value)> {
        doc.servers
            .iter()
            .filter(|id| doc.opened_on.contains(id) && doc.allows(**id, feature))
            .filter_map(|id| {
                let (source, options) =
                    self.servers[*id]
                        .caps
                        .provides(feature, &doc.language, &doc.path)?;
                Some((*id, source, options.clone()))
            })
            .collect()
    }

    pub(super) fn push_buffer(&mut self, path: &str) {
        let Some(doc) = self.docs.get(path) else {
            return;
        };
        let servers = doc
            .servers
            .iter()
            .map(|id| ServerInfo {
                name: self.servers[*id].name.clone(),
                state: self.servers[*id].state.name(),
                root: self.servers[*id].root.display().to_string(),
            })
            .collect();
        // Diagnostics come by themselves: Emacs does not ask for them.
        let features = Feature::ALL
            .iter()
            .filter(|f| **f != Feature::Diagnostics && !self.providers(doc, **f).is_empty())
            .map(|f| f.name())
            .collect();
        // Characters after which servers want to be asked, per feature.
        let characters = |feature: Feature, keys: &[&str]| {
            let mut found: Vec<String> = self
                .providers(doc, feature)
                .iter()
                .flat_map(|(_, _, options)| {
                    keys.iter()
                        .filter_map(|key| options[*key].as_array())
                        .flatten()
                        .filter_map(|c| c.as_str().map(String::from))
                        .collect::<Vec<_>>()
                })
                .collect();
            found.sort();
            found.dedup();
            found
        };
        let triggers = characters(Feature::Completion, &["triggerCharacters"]);
        let signature_triggers = characters(
            Feature::SignatureHelp,
            &["triggerCharacters", "retriggerCharacters"],
        );
        // One server formats while typing: only its characters count.
        let on_type_triggers = self
            .providers(doc, Feature::OnTypeFormatting)
            .first()
            .map_or(vec![], |(_, _, options)| {
                let more = options["moreTriggerCharacter"].as_array();
                std::iter::once(&options["firstTriggerCharacter"])
                    .chain(more.into_iter().flatten())
                    .filter_map(|c| c.as_str().map(String::from))
                    .collect()
            });
        let commands = self.commands(doc);
        self.send(ToEmacs::Buffer {
            path: path.to_string(),
            servers,
            features,
            triggers,
            signature_triggers,
            on_type_triggers,
            commands,
        });
    }

    /// The commands the buffer's servers say they can execute, now.
    pub(crate) fn commands(&self, doc: &Document) -> Vec<crate::wire::CommandInfo> {
        let mut commands: Vec<crate::wire::CommandInfo> = vec![];
        for id in &doc.servers {
            let server = &self.servers[*id];
            if server.state != State::Ready {
                continue;
            }
            for c in server.adapter.commands() {
                if commands.iter().any(|known| known.id == c.id) {
                    continue;
                }
                commands.push(crate::wire::CommandInfo {
                    id: c.id.to_string(),
                    title: c.title.to_string(),
                    server: server.name.clone(),
                    needs: c.needs,
                });
            }
            let dynamic = server
                .caps
                .dynamic
                .iter()
                .filter(|(_, method, _)| method == "workspace/executeCommand")
                .map(|(_, _, options)| options);
            for options in
                std::iter::once(&server.caps.fixed["executeCommandProvider"]).chain(dynamic)
            {
                for command in options["commands"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if commands.iter().any(|c| c.id == command) || server.adapter.hides(command) {
                        continue; // the first server in the language's list keeps the id
                    }
                    let title = server
                        .config
                        .commands
                        .get(command)
                        .and_then(|c| c.title.clone())
                        .unwrap_or_else(|| command.to_string());
                    // ponytail: every command takes its arguments from the document;
                    // "position" and "range" arrive with the adapters.
                    commands.push(crate::wire::CommandInfo {
                        id: command.to_string(),
                        title,
                        server: server.name.clone(),
                        needs: "nothing",
                    });
                }
            }
        }
        commands
    }

    pub(super) fn push_buffers_of(&mut self, server: usize) {
        let paths: Vec<String> = self
            .docs
            .values()
            .filter(|d| d.servers.contains(&server))
            .map(|d| d.path.clone())
            .collect();
        for path in paths {
            self.push_buffer(&path);
            self.schedule_pull(&path); // what the server offers may have changed
        }
    }
}
