use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use serde_json::Value;

use crate::caps::Feature;
use crate::settings::merge;

#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum RootChoice {
    #[default]
    Nearest,
    Outermost,
}

#[derive(Deserialize, Clone, Debug, Default)]
pub struct CommandConfig {
    pub title: Option<String>,
    #[serde(default)]
    pub arguments: Arguments,
}

/// What a command is given when the user runs it on a buffer.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Arguments {
    /// `[]`
    #[default]
    None,
    /// `[uri]`
    Uri,
    /// `[file name]`
    Path,
    /// `[{uri, version}]`
    Document,
    /// `[{textDocument: {uri}}]`
    TextDocument,
}

/// Roots the user pinned in Emacs, as absolute paths.
#[derive(Deserialize, Clone, Debug, Default)]
pub struct Pins {
    /// Directories that are roots for every server.
    #[serde(default)]
    pub roots: Vec<PathBuf>,
    /// Server name -> its root.
    #[serde(default, rename = "server-roots")]
    pub server_roots: HashMap<String, PathBuf>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct ServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Served to workspace/configuration and workspace/didChangeConfiguration.
    /// Strings may use ${root}, ${rootUri} and ${rootName}; the string
    /// "${null}" becomes JSON null.
    #[serde(default)]
    pub settings: Value,
    /// Files that mark this server's project root, searched from the file
    /// up to the repository root.
    #[serde(default)]
    pub roots: Vec<String>,
    /// Which directory with a marker is the root: "nearest" to the file
    /// (the default) or "outermost".
    #[serde(default)]
    pub root: RootChoice,
    /// Do not start without a marker file (for servers that are useless
    /// without their own configuration).
    #[serde(default, rename = "requires-root")]
    pub requires_root: bool,
    /// The adapter this server needs, by name (see src/adapter.rs). A fork
    /// or a renamed server reuses one by naming it.
    pub adapter: Option<String>,
    /// What is known about the server's commands, by id: a title for the
    /// list, and the arguments to send when the user runs one.
    #[serde(default)]
    pub commands: HashMap<String, CommandConfig>,
    /// The VS Code extension that ships this server, so that a project's
    /// `editor.defaultFormatter` can be recognised.
    #[serde(default, rename = "vscode-extension")]
    pub vscode_extension: Option<String>,
    /// Sent as initializationOptions; `settings` is sent when this is absent.
    #[serde(default, rename = "initialization-options")]
    pub initialization_options: Value,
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
pub fn fill_placeholders(value: &mut Value, root: &Path) {
    let uri = url::Url::from_file_path(root).map_or_default(String::from);
    let name = root
        .file_name()
        .map_or_default(|n| n.to_string_lossy().to_string());
    let path = root.to_str().unwrap_or_default();
    fn expand(value: &mut Value, vars: &[(&str, &str)]) {
        match value {
            // TOML has no null, and some servers tell null from absent.
            Value::String(s) if s == "${null}" => *value = Value::Null,
            Value::String(s) => {
                for (key, replacement) in vars {
                    *s = s.replace(key, replacement);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|v| expand(v, vars)),
            Value::Object(map) => map.values_mut().for_each(|v| expand(v, vars)),
            _ => {}
        }
    }
    expand(
        value,
        &[
            ("${rootUri}", uri.as_str()),
            ("${rootName}", name.as_str()),
            ("${root}", path),
            ("${workspaceFolder}", path),
        ],
    );
}

/// A language's use of a server, and the features it is (or is not) allowed
/// to serve for this language.
#[derive(Deserialize, Clone, Debug)]
pub struct ServerRef {
    pub name: String,
    #[serde(default)]
    only: Vec<Feature>,
    #[serde(default)]
    except: Vec<Feature>,
}

impl ServerRef {
    pub fn allows(&self, feature: Feature) -> bool {
        (self.only.is_empty() || self.only.contains(&feature)) && !self.except.contains(&feature)
    }
}

/// Servers, each given as a table or as just its name. Not an untagged enum:
/// that would not say which feature of a filter is misspelled.
fn server_refs<'de, D: Deserializer<'de>>(servers: D) -> Result<Vec<ServerRef>, D::Error> {
    Vec::<toml::Value>::deserialize(servers)?
        .into_iter()
        .map(|server| match server {
            toml::Value::String(name) => Ok(ServerRef {
                name,
                only: vec![],
                except: vec![],
            }),
            table => {
                let name = table.get("name").map(ToString::to_string);
                table.try_into().map_err(|e: toml::de::Error| {
                    let name = name.unwrap_or_default();
                    D::Error::custom(format!("server {name}: {}", e.message()))
                })
            }
        })
        .collect()
}

#[derive(Deserialize, Clone, Debug)]
pub struct Language {
    pub name: String,
    pub extensions: Vec<String>,
    #[serde(deserialize_with = "server_refs")]
    pub servers: Vec<ServerRef>,
}

/// A languages.toml as written: what an entry leaves out is known only once
/// the files are merged.
#[derive(Deserialize, Default)]
struct File {
    #[serde(default)]
    server: HashMap<String, Value>,
    #[serde(default)]
    language: Vec<Value>,
}

impl File {
    /// Merge the entries of `over` into those of the same name.
    fn merge(&mut self, over: File) {
        for (name, server) in over.server {
            merge(self.server.entry(name).or_default(), &server);
        }
        for language in over.language {
            match self
                .language
                .iter_mut()
                .find(|l| l["name"] == language["name"])
            {
                Some(base) => merge(base, &language),
                None => self.language.push(language),
            }
        }
    }
}

pub struct Config {
    pub servers: HashMap<String, ServerConfig>,
    pub languages: Vec<Language>,
}

impl Config {
    pub fn load(user: Option<&Path>) -> Result<Config> {
        let builtin = include_str!("../languages.toml");
        let Some(path) = user else {
            return Config::parse(builtin, "").context("built-in languages.toml");
        };
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Config::parse(builtin, &text).with_context(|| format!("parsing {}", path.display()))
    }

    fn parse(builtin: &str, user: &str) -> Result<Config> {
        let mut file: File = toml::from_str(builtin)?;
        file.merge(toml::from_str(user)?);
        let servers = file
            .server
            .into_iter()
            .map(|(name, server)| {
                let server =
                    serde_json::from_value(server).with_context(|| format!("server {name}"))?;
                Ok((name, server))
            })
            .collect::<Result<_>>()?;
        let languages = file
            .language
            .into_iter()
            .map(|language| {
                let name = language["name"].to_string();
                serde_json::from_value(language).with_context(|| format!("language {name}"))
            })
            .collect::<Result<_>>()?;
        Ok(Config { servers, languages })
    }

    /// The file name extensions some server answers for.
    pub fn extensions(&self) -> impl Iterator<Item = &str> {
        self.languages
            .iter()
            .filter(|l| !l.servers.is_empty())
            .flat_map(|l| l.extensions.iter().map(String::as_str))
    }

    pub fn language_for(&self, path: &Path) -> Option<&Language> {
        let ext = path.extension()?.to_str()?;
        self.languages
            .iter()
            .find(|l| l.extensions.iter().any(|e| e == ext))
    }
}

/// Nearest ancestor holding one of the language's root markers, else the
/// nearest `.git`, else the file's own directory.
/// The repository `path` is in: the nearest directory upward holding `.git`,
/// as a directory or as a file (a submodule is its own repository).
pub fn repository(path: &Path) -> Option<&Path> {
    path.ancestors().find(|d| d.join(".git").exists())
}

/// The project root of server `name` for `file`, and why it was chosen.
/// `Err` when the server needs its marker file and there is none.
pub fn find_root(
    name: &str,
    server: &ServerConfig,
    file: &Path,
    pins: &Pins,
) -> Result<(PathBuf, String), String> {
    let dir = file.parent().unwrap_or(Path::new("/"));
    let repo = repository(dir);
    // A pinned root that contains the file wins; the deepest one if several do.
    if let Some(pin) = pins.server_roots.get(name).filter(|p| dir.starts_with(p)) {
        return Ok((pin.clone(), format!("pinned for {name} in .dir-locals.el")));
    }
    if let Some(pin) = pins
        .roots
        .iter()
        .filter(|p| dir.starts_with(p))
        .max_by_key(|p| p.components().count())
    {
        return Ok((pin.clone(), "pinned in .dir-locals.el".to_string()));
    }
    // Nothing above the repository is looked at.
    let marked = |d: &Path| server.roots.iter().any(|n| d.join(n).exists());
    let named = |d: &Path| {
        server
            .roots
            .iter()
            .find(|n| d.join(n).exists())
            .cloned()
            .unwrap_or_default()
    };
    let within: Vec<&Path> = dir
        .ancestors()
        .take_while(|d| repo.is_none_or(|r| d.starts_with(r)))
        .collect();
    let found = match (server.root, repo) {
        (RootChoice::Outermost, Some(_)) => within
            .iter()
            .rev()
            .copied()
            .find(|d| marked(d))
            .map(|d| (d, "outermost")),
        // ponytail: outside a repository there is no upper bound, so the
        // outermost marker could be anywhere up to /; the nearest is used.
        _ => within
            .iter()
            .copied()
            .find(|d| marked(d))
            .map(|d| (d, "nearest")),
    };
    match (found, repo) {
        (Some((d, which)), _) => Ok((d.to_path_buf(), format!("{which} {}", named(d)))),
        (None, _) if server.requires_root => Err(format!(
            "needs one of {} between the file and the repository root",
            server.roots.join(", ")
        )),
        (None, Some(repo)) if server.roots.is_empty() => {
            Ok((repo.to_path_buf(), "repository root".to_string()))
        }
        (None, Some(repo)) => Ok((
            repo.to_path_buf(),
            format!("repository root, no {} found", server.roots.join(" or ")),
        )),
        (None, None) => Ok((
            dir.to_path_buf(),
            "the file's directory, not in a repository".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roots() {
        let top = std::env::temp_dir().join(format!("fate-lsp-roots-{}", std::process::id()));
        let mk = |p: &str| {
            let path = top.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
        };
        // A marker above the repository, a repository with a Go module in a
        // subfolder, nested packages, and a submodule (.git is a file).
        for p in [
            "go.mod",
            "package.json",
            "repo/.git/HEAD",
            "repo/go/go.mod",
            "repo/go/cmd/main.go",
            "repo/package.json",
            "repo/web/package.json",
            "repo/web/src/a.ts",
            "repo/c/x.c",
            "repo/sub/.git",
            "repo/sub/lib/y.go",
            "loose/z.go",
        ] {
            mk(p);
        }
        let server = |roots: &[&str], root: &str, required: bool| -> ServerConfig {
            toml::from_str(&format!(
                "command = \"x\"\nroots = {roots:?}\nroot = \"{root}\"\nrequires-root = {required}"
            ))
            .unwrap()
        };
        let none = Pins::default();
        let root = |cfg: &ServerConfig, file: &str, pins: &Pins| {
            find_root("s", cfg, &top.join(file), pins).map(|(p, why)| {
                (
                    p.strip_prefix(&top).unwrap().to_str().unwrap().to_string(),
                    why,
                )
            })
        };
        let ok = |p: &str, why: &str| Ok((p.to_string(), why.to_string()));

        let go = server(&["go.work", "go.mod"], "nearest", false);
        assert_eq!(
            root(&go, "repo/go/cmd/main.go", &none),
            ok("repo/go", "nearest go.mod")
        );
        // The submodule is its own repository: the go.mod above it is not seen.
        assert_eq!(
            root(&go, "repo/sub/lib/y.go", &none),
            ok("repo/sub", "repository root, no go.work or go.mod found")
        );
        let ts = server(&["package.json"], "outermost", false);
        // Outermost inside the repository, never the one above it.
        assert_eq!(
            root(&ts, "repo/web/src/a.ts", &none),
            ok("repo", "outermost package.json")
        );
        assert_eq!(
            root(
                &server(&["package.json"], "nearest", false),
                "repo/web/src/a.ts",
                &none
            ),
            ok("repo/web", "nearest package.json")
        );
        assert_eq!(
            root(&server(&[], "nearest", false), "repo/c/x.c", &none),
            ok("repo", "repository root")
        );
        // A server that needs its own file does not start without it.
        assert!(
            root(
                &server(&["tailwind.config.js"], "nearest", true),
                "repo/web/src/a.ts",
                &none
            )
            .unwrap_err()
            .contains("tailwind.config.js")
        );
        // Outside a repository: the nearest marker, else the file's directory.
        assert_eq!(
            root(
                &server(&["go.mod"], "outermost", false),
                "loose/z.go",
                &none
            ),
            ok("", "nearest go.mod")
        );
        assert_eq!(
            root(&server(&["nothing"], "nearest", false), "loose/z.go", &none),
            ok("loose", "the file's directory, not in a repository")
        );
        // Pins win, a server's own pin first; a pin elsewhere does not apply.
        let pins = Pins {
            roots: vec![top.join("repo/web"), top.join("repo/go")],
            server_roots: HashMap::from([("s".to_string(), top.join("repo/web/src"))]),
        };
        assert_eq!(
            root(&ts, "repo/web/src/a.ts", &pins),
            ok("repo/web/src", "pinned for s in .dir-locals.el")
        );
        assert_eq!(
            find_root("other", &ts, &top.join("repo/web/src/a.ts"), &pins)
                .unwrap()
                .1,
            "pinned in .dir-locals.el"
        );
        assert_eq!(
            root(&ts, "repo/c/x.c", &pins),
            ok("repo", "outermost package.json")
        );
        std::fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    fn placeholders_expand_per_root() {
        let config: ServerConfig =
            toml::from_str(r#"command = "x"
                              settings = { folder = { uri = "${rootUri}", name = "${rootName}" }, n = 1, nothing = "${null}" }"#).unwrap();
        let config = config.for_root(Path::new("/work/app"));
        assert_eq!(config.settings["folder"]["uri"], "file:///work/app");
        assert_eq!(config.settings["folder"]["name"], "app");
        assert_eq!(config.settings["n"], 1);
        assert!(
            config.settings.as_object().unwrap().contains_key("nothing")
                && config.settings["nothing"].is_null()
        );
    }

    #[test]
    fn server_filters() {
        let config = Config::parse(
            "",
            r#"[[language]]
               name = "python"
               extensions = ["py"]
               servers = ["pyright", { name = "ruff", only = ["diagnostics", "formatting"] }, { name = "x", except = ["hover"] }]"#,
        )
        .unwrap();
        let servers = &config.languages[0].servers;
        assert!(servers[0].allows(Feature::Completion));
        assert!(servers[1].allows(Feature::Diagnostics) && !servers[1].allows(Feature::Completion));
        assert!(servers[2].allows(Feature::Completion) && !servers[2].allows(Feature::Hover));
        assert_eq!(servers[1].name, "ruff");

        // A typo would silently turn a feature on or off.
        let typo = r#"[[language]]
                      name = "python"
                      extensions = ["py"]
                      servers = [{ name = "ruff", only = ["hoover"] }]"#;
        let error = format!("{:#}", Config::parse("", typo).err().unwrap());
        assert!(
            error.contains("server \"ruff\": unknown variant `hoover`"),
            "{error}"
        );
    }

    #[test]
    fn user_entries_merge_into_builtin_ones() {
        let builtin = r#"
            [server.a]
            command = "a"
            args = ["--stdio"]
            roots = ["a.toml"]
            requires-root = true
            [server.a.settings]
            a = { check = true, lint = { level = 1, rules = ["x", "y"] } }
            [server.b]
            command = "b"
            [[language]]
            name = "one"
            extensions = ["1", "one"]
            servers = ["a", "b"]
            [[language]]
            name = "two"
            extensions = ["2"]
            servers = ["b"]"#;
        let user = r#"
            [server.a]
            command = "other-a"
            [server.a.settings]
            a = { lint = { rules = ["z"] } }
            "a.lint.level" = 2
            [server.c]
            command = "c"
            [[language]]
            name = "one"
            servers = ["c"]
            [[language]]
            name = "three"
            extensions = ["3"]
            servers = ["c"]"#;
        let config = Config::parse(builtin, user).unwrap();
        // What the user leaves out is as built in; a list is replaced.
        let a = config.servers["a"].for_root(Path::new("/"));
        assert_eq!(a.command, "other-a");
        assert_eq!(a.args, ["--stdio"]);
        assert_eq!(a.roots, ["a.toml"]);
        assert!(a.requires_root);
        assert_eq!(
            a.settings,
            serde_json::json!({"a": {"check": true, "lint": {"level": 2, "rules": ["z"]}}})
        );
        assert_eq!(config.servers["b"].command, "b");
        let servers = |file: &str| {
            let language = config.language_for(Path::new(file)).unwrap();
            let servers = language.servers.iter().map(|s| s.name.as_str());
            (language.name.as_str(), servers.collect::<Vec<_>>())
        };
        assert_eq!(servers("x.one"), ("one", vec!["c"]));
        assert_eq!(servers("x.2"), ("two", vec!["b"]));
        assert_eq!(servers("x.3"), ("three", vec!["c"]));

        // A language whose servers are taken away is not answered for.
        let none = "[[language]]\nname = \"one\"\nservers = []";
        let config = Config::parse(builtin, none).unwrap();
        assert_eq!(config.extensions().collect::<Vec<_>>(), ["2"]);

        // An entry that is not built in has to be complete, and says so.
        let error = |user| format!("{:#}", Config::parse(builtin, user).err().unwrap());
        let message = error("[server.new]\nargs = []");
        assert!(
            message.contains("server new: missing field `command`"),
            "{message}"
        );
        let message = error("[[language]]\nname = \"new\"\nservers = []");
        assert!(
            message.contains("language \"new\": missing field `extensions`"),
            "{message}"
        );
    }

    #[test]
    fn builtin_languages_have_their_servers() {
        let config = Config::load(None).unwrap();
        for language in &config.languages {
            for server in &language.servers {
                assert!(
                    config.servers.contains_key(&server.name),
                    "{}: no server {}",
                    language.name,
                    server.name
                );
            }
        }
    }
}
