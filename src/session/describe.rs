//! The report of `fate-lsp-describe`.

use std::fmt::Write as _;

use serde_json::Value;

use super::Session;
use crate::caps::{DIAGNOSTICS, FEATURES, PULL_DIAGNOSTICS, Source, feature};

impl Session {
    pub(super) fn describe(&mut self, path: &str, formatter: Option<&str>) -> String {
        let mut out = String::new();
        let Some(doc) = self.docs.get(path) else {
            return format!(
                "{path}\n\nNot managed: no language in the configuration matches this file.\n"
            );
        };
        let _ = writeln!(
            out,
            "{path}\nlanguage: {}   version: {}\n",
            doc.language, doc.version
        );
        for id in &doc.servers {
            let s = &self.servers[*id];
            let encoding = if s.utf8 { "utf-8" } else { "utf-16" };
            let _ = writeln!(
                out,
                "server {}   state: {}   root: {}   positions: {encoding}   restarts: {}",
                s.name,
                s.state.name(),
                s.root.display(),
                s.restarts
            );
            let _ = writeln!(out, "    root chosen by: {}", s.root_why);
            if let Some(adapter) = &s.config.adapter {
                let _ = writeln!(out, "    adapter: {adapter}");
            }
            if let Some((level, text)) = &s.status {
                let _ = writeln!(
                    out,
                    "    says: {}{}",
                    ["", "error", "warning", "fine"][(*level as usize).min(3)],
                    if text.is_empty() {
                        String::new()
                    } else {
                        format!(", {text}")
                    }
                );
            }
            let unsupported = s.caps.unsupported();
            if !unsupported.is_empty() {
                let _ = writeln!(
                    out,
                    "    offered, not supported: {}",
                    unsupported.join(", ")
                );
            }
            if !s.unhandled.is_empty() {
                let _ = writeln!(
                    out,
                    "    not handled (an adapter would have to): {}",
                    s.unhandled.iter().cloned().collect::<Vec<_>>().join(", ")
                );
            }
        }
        for (name, reason) in &doc.unavailable {
            let _ = writeln!(out, "server {name}   NOT STARTED: {reason}");
        }
        let _ = writeln!(out, "\n{:<20}provided by", "feature");
        for f in FEATURES {
            let providers: Vec<String> = doc
                .servers
                .iter()
                .filter_map(|id| {
                    let s = &self.servers[*id];
                    let (source, _) = s.caps.provides(f, &doc.language, &doc.path)?;
                    let how = if !doc.allows(*id, f.name) {
                        "disabled by config"
                    } else if source == Source::Static {
                        "static"
                    } else {
                        "dynamic"
                    };
                    Some(format!("{} ({how})", s.name))
                })
                .collect();
            let who = if providers.is_empty() {
                "no server".to_string()
            } else {
                providers.join(", ")
            };
            let note = if f.implemented || providers.is_empty() {
                ""
            } else {
                "   [not implemented in fate-lsp yet]"
            };
            let _ = writeln!(out, "{:<20}{who}{note}", f.name);
        }
        let pushing: Vec<String> = doc
            .servers
            .iter()
            .filter(|id| doc.allows(**id, DIAGNOSTICS))
            .map(|id| {
                let s = &self.servers[*id];
                let how = if s
                    .caps
                    .provides(feature(PULL_DIAGNOSTICS), &doc.language, &doc.path)
                    .is_some()
                {
                    "pulled"
                } else {
                    "pushed"
                };
                format!("{} ({how})", s.name)
            })
            .collect();
        let _ = writeln!(
            out,
            "{:<20}{}",
            DIAGNOSTICS,
            if pushing.is_empty() {
                "no server".to_string()
            } else {
                pushing.join(", ")
            }
        );
        let servers = doc.servers.clone();
        let all_commands = self.commands(doc);
        for id in &servers {
            // Later layers win; each value is listed with the layer it came from.
            let mut values: Vec<(String, Value, String)> = vec![];
            for layer in self.settings_layers(*id, Some(path)) {
                let mut flat = vec![];
                crate::settings::leaves(&layer.tree, "", &mut flat);
                for (key, value) in flat.into_iter().filter(|(key, _)| !key.is_empty()) {
                    values.retain(|(k, _, _)| {
                        k != &key
                            && !k.starts_with(&format!("{key}."))
                            && !key.starts_with(&format!("{k}."))
                    });
                    values.push((key, value, layer.name.clone()));
                }
            }
            values.sort_by(|a, b| a.0.cmp(&b.0));
            let commands: Vec<_> = all_commands
                .iter()
                .filter(|c| c.server == self.servers[*id].name)
                .collect();
            let _ = writeln!(
                out,
                "\n--- commands of {}{}",
                self.servers[*id].name,
                if commands.is_empty() {
                    ": none"
                } else {
                    "   (M-x fate-lsp-run-command)"
                }
            );
            for c in commands {
                let title = if c.title == c.id {
                    String::new()
                } else {
                    format!("\"{}\"   ", c.title)
                };
                if self.servers[*id]
                    .adapter
                    .commands()
                    .iter()
                    .any(|a| a.id == c.id)
                {
                    let _ = writeln!(
                        out,
                        "{}   {title}from the adapter, needs: {}",
                        c.id, c.needs
                    );
                } else {
                    let shape = self.servers[*id]
                        .config
                        .commands
                        .get(&c.id)
                        .map_or_default(|k| k.arguments);
                    let _ = writeln!(out, "{}   {title}arguments: {shape:?}", c.id);
                }
            }
            let _ = writeln!(
                out,
                "\n--- settings sent to {} for this file{}",
                self.servers[*id].name,
                if values.is_empty() { ": none" } else { "" }
            );
            for (key, value, layer) in values {
                let _ = writeln!(out, "{key} = {value}   [{layer}]");
            }
        }
        let Some(doc) = self.docs.get(path) else {
            return out;
        };
        let (language, candidates) = (
            doc.language.clone(),
            self.providers(doc, "formatting")
                .iter()
                .map(|p| p.0)
                .collect::<Vec<_>>(),
        );
        if !candidates.is_empty() {
            let line = match self.formatter(path, &language, &candidates, formatter, false) {
                Ok(server) => self.servers[server].name.clone(),
                Err(Ok(choice)) => format!(
                    "not chosen yet; M-x fate-lsp-choose-formatter offers {}",
                    choice["choose"]["options"]
                ),
                Err(Err(problem)) => problem,
            };
            let _ = writeln!(out, "\nformatter: {line}");
        }
        let Some(doc) = self.docs.get(path) else {
            return out;
        };
        for id in &doc.servers {
            let s = &self.servers[*id];
            let _ = writeln!(out, "\n--- {} log (last {} lines)", s.name, s.log.len());
            for line in &s.log {
                let _ = writeln!(out, "{line}");
            }
        }
        out
    }
}
