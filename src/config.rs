use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::caps::{DIAGNOSTICS, FEATURES, PULL_DIAGNOSTICS};

#[derive(Deserialize, Clone, Debug)]
pub struct ServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Served to workspace/configuration and workspace/didChangeConfiguration.
    /// Strings may use ${root}, ${rootUri} and ${rootName}; the string
    /// "${null}" becomes JSON null.
    #[serde(default)]
    pub settings: serde_json::Value,
    /// The VS Code extension that ships this server, so that a project's
    /// `editor.defaultFormatter` can be recognised.
    #[serde(default, rename = "vscode-extension")]
    pub vscode_extension: Option<String>,
    /// Sent as initializationOptions; `settings` is sent when this is absent.
    #[serde(default, rename = "initialization-options")]
    pub initialization_options: serde_json::Value,
}

impl ServerConfig {
    /// This configuration with the ${...} placeholders filled in for `root`,
    /// and dotted setting keys turned into nested objects.
    pub fn for_root(&self, root: &Path) -> ServerConfig {
        let mut config = self.clone();
        config.settings = crate::settings::expand_mixed(&config.settings);
        fill_placeholders(&mut config.settings, root);
        fill_placeholders(&mut config.initialization_options, root);
        config
    }
}

/// Replace ${root}, ${rootUri}, ${rootName} and VS Code's ${workspaceFolder}
/// in every string; the string "${null}" becomes JSON null.
pub fn fill_placeholders(value: &mut serde_json::Value, root: &Path) {
    let uri = url::Url::from_file_path(root).map(String::from).unwrap_or_default();
    let name = root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let path = root.to_str().unwrap_or_default();
    fn expand(value: &mut serde_json::Value, vars: &[(&str, &str)]) {
        match value {
            // TOML has no null, and some servers tell null from absent.
            serde_json::Value::String(s) if s == "${null}" => *value = serde_json::Value::Null,
            serde_json::Value::String(s) => {
                for (key, replacement) in vars {
                    *s = s.replace(key, replacement);
                }
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(|v| expand(v, vars)),
            serde_json::Value::Object(map) => map.values_mut().for_each(|v| expand(v, vars)),
            _ => {}
        }
    }
    expand(value, &[("${rootUri}", uri.as_str()), ("${rootName}", name.as_str()), ("${root}", path), ("${workspaceFolder}", path)]);
}

/// A language's use of a server: just its name, or its name plus the
/// features it is (or is not) allowed to serve for this language.
#[derive(Deserialize, Clone, Debug)]
#[serde(untagged)]
pub enum ServerRef {
    Name(String),
    Filtered {
        name: String,
        #[serde(default)]
        only: Vec<String>,
        #[serde(default)]
        except: Vec<String>,
    },
}

impl ServerRef {
    pub fn name(&self) -> &str {
        match self {
            ServerRef::Name(name) | ServerRef::Filtered { name, .. } => name,
        }
    }

    pub fn allows(&self, feature: &str) -> bool {
        match self {
            ServerRef::Name(_) => true,
            ServerRef::Filtered { only, except, .. } => {
                (only.is_empty() || only.iter().any(|f| f == feature)) && !except.iter().any(|f| f == feature)
            }
        }
    }

    fn features(&self) -> impl Iterator<Item = &String> {
        let (only, except): (&[String], &[String]) = match self {
            ServerRef::Name(_) => (&[], &[]),
            ServerRef::Filtered { only, except, .. } => (only, except),
        };
        only.iter().chain(except)
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct Language {
    pub name: String,
    pub extensions: Vec<String>,
    #[serde(default)]
    pub roots: Vec<String>,
    pub servers: Vec<ServerRef>,
}

#[derive(Deserialize, Default)]
struct File {
    #[serde(default)]
    server: HashMap<String, ServerConfig>,
    #[serde(default)]
    language: Vec<Language>,
}

pub struct Config {
    pub servers: HashMap<String, ServerConfig>,
    pub languages: Vec<Language>,
}

impl Config {
    pub fn load(user: Option<&Path>) -> Result<Config> {
        let base: File = toml::from_str(include_str!("../languages.toml")).context("built-in languages.toml")?;
        let mut config = Config { servers: base.server, languages: base.language };
        if let Some(path) = user {
            let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
            let user: File = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
            config.servers.extend(user.server);
            for lang in user.language {
                config.languages.retain(|l| l.name != lang.name);
                config.languages.push(lang);
            }
        }
        // A typo in a filter would silently enable or disable a feature.
        for lang in &config.languages {
            for name in lang.servers.iter().flat_map(ServerRef::features) {
                if name != DIAGNOSTICS && !FEATURES.iter().any(|f| f.name == name && f.name != PULL_DIAGNOSTICS) {
                    anyhow::bail!("language `{}`: unknown feature `{name}` in a server filter", lang.name);
                }
            }
        }
        Ok(config)
    }

    pub fn language_for(&self, path: &Path) -> Option<&Language> {
        let ext = path.extension()?.to_str()?;
        self.languages.iter().find(|l| l.extensions.iter().any(|e| e == ext))
    }
}

/// Nearest ancestor holding one of the language's root markers, else the
/// nearest `.git`, else the file's own directory.
pub fn find_root(lang: &Language, file: &Path) -> PathBuf {
    let dir = file.parent().unwrap_or(Path::new("/"));
    let has = |d: &Path, names: &[String]| names.iter().any(|n| d.join(n).exists());
    let git = [".git".to_string()];
    dir.ancestors()
        .find(|d| has(d, &lang.roots))
        .or_else(|| dir.ancestors().find(|d| has(d, &git)))
        .unwrap_or(dir)
        .to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_expand_per_root() {
        let config: ServerConfig =
            toml::from_str(r#"command = "x"
                              settings = { folder = { uri = "${rootUri}", name = "${rootName}" }, n = 1, nothing = "${null}" }"#).unwrap();
        let config = config.for_root(Path::new("/work/app"));
        assert_eq!(config.settings["folder"]["uri"], "file:///work/app");
        assert_eq!(config.settings["folder"]["name"], "app");
        assert_eq!(config.settings["n"], 1);
        assert!(config.settings.as_object().unwrap().contains_key("nothing") && config.settings["nothing"].is_null());
    }

    #[test]
    fn server_filters() {
        let file: File = toml::from_str(
            r#"[[language]]
               name = "python"
               extensions = ["py"]
               servers = ["pyright", { name = "ruff", only = ["diagnostics", "formatting"] }, { name = "x", except = ["hover"] }]"#,
        )
        .unwrap();
        let servers = &file.language[0].servers;
        assert!(servers[0].allows("completion"));
        assert!(servers[1].allows("diagnostics") && !servers[1].allows("completion"));
        assert!(servers[2].allows("completion") && !servers[2].allows("hover"));
        assert_eq!(servers[1].name(), "ruff");
    }
}
