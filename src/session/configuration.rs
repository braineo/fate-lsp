//! workspace/configuration and workspace/didChangeConfiguration.

use std::path::Path;

use serde_json::{Value, json};

use super::Session;
use crate::server::State;

impl Session {
    /// The settings layers for `server` and the file `scope` (or its project
    /// root when there is none), in merge order.
    pub(super) fn settings_layers(
        &mut self,
        server: usize,
        scope: Option<&str>,
    ) -> Vec<crate::settings::Layer> {
        let s = &self.servers[server];
        let mut errors = vec![];
        let mut layers = vec![crate::settings::Layer {
            name: format!("server definition of {}", s.name),
            tree: s.config.settings.clone(),
        }];
        layers.extend(
            self.settings
                .layers(&s.root, scope.map(Path::new), &mut errors),
        );
        for error in errors {
            if self.reported.insert(error.clone()) {
                self.message(1, format!("settings ignored: {error}"));
            }
        }
        layers
    }

    /// Everything that is set for `scope`, editor-only keys included.
    pub(super) fn settings_tree(&mut self, server: usize, scope: Option<&str>) -> Value {
        let mut tree = json!({});
        // A layer without settings is null, which must not erase the others.
        for layer in self
            .settings_layers(server, scope)
            .iter()
            .filter(|l| !l.tree.is_null())
        {
            crate::settings::merge(&mut tree, &layer.tree);
        }
        tree
    }

    /// What `server` is sent for `scope`.
    pub(super) fn resolved_settings(&mut self, server: usize, scope: Option<&str>) -> Value {
        let mut tree = crate::settings::for_server(self.settings_tree(server, scope));
        let s = &self.servers[server];
        s.adapter.settings(&mut tree, &s.root, scope.map(Path::new));
        tree
    }

    pub(super) fn settings_changed(&mut self) {
        // Mistakes that were reported once may be reported again after an edit.
        self.reported.retain(|r| !r.contains(".json: "));
        for id in 0..self.servers.len() {
            if self.servers[id].state == State::Ready {
                let settings = self.resolved_settings(id, None);
                self.servers[id].notify(
                    "workspace/didChangeConfiguration",
                    json!({"settings": settings}),
                );
            }
        }
    }
}
