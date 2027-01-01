//! Code lenses: those of a document are asked for once per text, and each
//! gets its command, and with it its title, when it comes into view.

use serde_json::{Value, json};

use super::Session;
use crate::caps::Feature;
use crate::results::{Fit, Response};
use crate::wire::Pos;

/// A title without the names of VS Code's icons, such as `$(play)`.
fn title(command: &Value) -> String {
    let mut rest = command["title"].as_str().unwrap_or_default();
    let mut out = String::new();
    while let Some((before, after)) = rest.split_once("$(") {
        let Some((_, after)) = after.split_once(')') else {
            break;
        };
        out += before;
        rest = after;
    }
    out += rest;
    out.trim().to_string()
}

impl Session {
    pub(super) fn keep_code_lenses(&mut self, path: &str, responses: Vec<Response>) {
        let Some(doc) = self.docs.get_mut(path) else {
            return;
        };
        let mut lenses = vec![];
        for response in responses {
            if let Value::Array(items) = response.result {
                lenses.extend(items.into_iter().map(|lens| (response.server, lens)));
            }
        }
        // In the order of the text; those of one place as the servers gave them.
        lenses.sort_by_key(|(_, lens)| {
            let start = &lens["range"]["start"];
            (start["line"].as_u64(), start["character"].as_u64())
        });
        doc.lenses = Some((doc.version, lenses));
    }

    /// What the servers said no longer holds.
    pub(super) fn forget_lenses(&mut self) {
        for doc in self.docs.values_mut() {
            doc.lenses = None;
        }
        // An answer on its way may be from before.
        self.cancel_code_lenses();
    }

    /// Get the lenses in `range` their commands, then answer request `id`.
    pub(super) fn resolve_code_lenses(&mut self, id: u64, path: String, range: Option<(Pos, Pos)>) {
        let doc = &self.docs[&path];
        let (first, last) = range.map_or((0, u32::MAX), |(start, end)| (start.0, end.0));
        let resolving: Vec<usize> = self
            .providers(doc, Feature::CodeLens)
            .into_iter()
            .filter(|(_, _, options)| options["resolveProvider"] == true)
            .map(|(server, ..)| server)
            .collect();
        let mut indices = vec![];
        let mut params = vec![];
        for (index, (server, lens)) in doc.lenses.iter().flat_map(|(_, l)| l).enumerate() {
            let line: u32 = lens["range"]["start"]["line"].as_u64().unwrap_or(0).fit();
            if lens["command"].is_null()
                && (first..=last).contains(&line)
                && resolving.contains(server)
            {
                indices.push(index);
                params.push((*server, lens.clone()));
            }
        }
        if params.is_empty() {
            self.finish(id, self.code_lenses(&path));
        } else {
            self.send_lens_requests(id, path, indices, params);
        }
    }

    pub(super) fn code_lenses_resolved(
        &mut self,
        id: u64,
        path: &str,
        indices: &[usize],
        responses: Vec<Response>,
    ) {
        if let Some(doc) = self.docs.get_mut(path)
            && let Some((_, lenses)) = &mut doc.lenses
        {
            for response in responses {
                if let Some((_, lens)) = lenses.get_mut(indices[response.nth]) {
                    lens["command"] = response.result["command"].clone();
                }
            }
        }
        self.finish(id, self.code_lenses(path));
    }

    /// All lenses that have a title, as [{index, line, title}].
    fn code_lenses(&self, path: &str) -> Value {
        let lenses = self.docs.get(path).and_then(|doc| doc.lenses.as_ref());
        lenses
            .into_iter()
            .flat_map(|(_, lenses)| lenses)
            .enumerate()
            .map(|(index, (_, lens))| (index, lens, title(&lens["command"])))
            .filter(|(.., title)| !title.is_empty())
            .map(|(index, lens, title)| {
                json!({"index": index, "line": lens["range"]["start"]["line"], "title": title})
            })
            .collect()
    }

    pub(super) fn run_code_lens(&mut self, id: u64, path: String, index: usize, shown: &str) {
        let doc = &self.docs[&path];
        let lens = doc
            .lenses
            .as_ref()
            .filter(|(version, _)| *version == doc.version)
            .and_then(|(_, lenses)| lenses.get(index))
            .filter(|(_, lens)| title(&lens["command"]) == shown);
        let Some((server, lens)) = lens else {
            return self.fail(id, "the code lenses have changed");
        };
        let (server, command) = (*server, lens["command"].clone());
        self.run_command(id, path, server, &command);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_without_icons() {
        let of = |text: &str| title(&json!({"title": text}));
        assert_eq!(of("$(play) Run | $(bug)Debug"), "Run | Debug");
        assert_eq!(of("costs $(5"), "costs $(5");
        assert_eq!(title(&Value::Null), "");
    }
}
