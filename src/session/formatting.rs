//! Which server formats a document.

use serde_json::{Value, json};

use super::Session;

impl Session {
    /// The server that formats `path`, out of `candidates`, which are not
    /// empty. `chosen` is the one Emacs is configured with, if any; with
    /// `choose` the choice is offered even so. `Err(Ok(..))` asks Emacs to let
    /// the user choose; `Err(Err(..))` says why nobody will format.
    pub(super) fn formatter(
        &mut self,
        path: &str,
        language: &str,
        candidates: &[usize],
        chosen: Option<&str>,
        choose: bool,
    ) -> Result<usize, Result<Value, String>> {
        let names: Vec<&str> = candidates
            .iter()
            .map(|id| self.servers[*id].name.as_str())
            .collect();
        let choice = Err(Ok(
            json!({"choose": {"options": names, "current": chosen, "language": language}}),
        ));
        if choose {
            return choice;
        }
        if let Some(name) = chosen {
            let found = candidates.iter().find(|id| self.servers[**id].name == name);
            return found.copied().ok_or_else(|| Err(format!("the formatter is set to \"{name}\", which does not offer formatting here; the servers that do: {}", names.join(", "))));
        }
        // VS Code's own setting, for projects that are already set up for it.
        // One that names something else (Prettier is not a language server) is ignored.
        let tree = self.settings_tree(candidates[0], Some(path));
        let block = &tree[format!("[{language}]")]["editor"]["defaultFormatter"];
        if let Some(extension) = block
            .as_str()
            .or(tree["editor"]["defaultFormatter"].as_str())
            && let Some(id) = candidates
                .iter()
                .find(|id| self.servers[**id].config.vscode_extension.as_deref() == Some(extension))
        {
            return Ok(*id);
        }
        if candidates.len() == 1 {
            Ok(candidates[0])
        } else {
            choice
        }
    }
}
