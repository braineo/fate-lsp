//! Adapters: the code a server needs beyond the protocol.
//!
//! A server definition names one with `adapter = "..."`; the session never
//! looks at a server's name. Every hook has a default that does nothing, so
//! a server without an adapter still gets every standard feature.
//!
//! This file holds what adapters share; each adapter is a file of its own
//! in `adapter/`.
//!
//! Hooks that exist are the ones an adapter here uses: capabilities,
//! settings, server requests, server notifications, user commands and client
//! commands. The others in docs/DESIGN.md (root, document, fix-up) are added
//! with the first adapter that needs them.

use serde_json::Value;
use std::path::Path;

/// What an adapter wants done. The session does it; an adapter never talks
/// to Emacs itself, and these are all it can ask for.
#[derive(Debug, PartialEq)]
pub enum Effect {
    /// The server's state, for the mode line: level 1 error, 2 warning, 3 fine.
    Status {
        level: u8,
        text: String,
    },
    /// Text in a buffer of its own, in the mode of `language` if there is one.
    ShowText {
        title: String,
        text: String,
        language: &'static str,
    },
    OpenUrl(String),
    /// Location, Location[] or LocationLink[] as the server gave it.
    Goto(Value),
    Message {
        level: u8,
        text: String,
    },
    /// A command line to run where its output can be read and its errors
    /// visited (in Emacs, a compilation buffer). Only ever run as a
    /// choice the user made, from a prompt, a code lens or a code action.
    Run {
        program: String,
        args: Vec<String>,
        cwd: String,
        env: Vec<(String, String)>,
    },
    /// A question with choices; what the chosen one does. Nothing happens
    /// if the user chooses none.
    Ask {
        question: String,
        choices: Vec<(String, Vec<Effect>)>,
    },
}

/// A command an adapter offers in a buffer.
pub struct UserCommand {
    pub id: &'static str,
    pub title: &'static str,
    /// "nothing", "position" or "range".
    pub needs: &'static str,
}

/// The buffer a user command is run on, in the server's own positions.
pub struct Target<'a> {
    pub uri: &'a str,
    pub start: Value,
}

pub trait Adapter: Sync {
    /// Initialize: `capabilities.experimental` to advertise.
    fn capabilities(&self) -> Value {
        Value::Null
    }

    /// Settings: adjust what the server is sent for `file` (or, without
    /// one, for the project at `root`).
    fn settings(&self, _tree: &mut Value, _root: &Path, _file: Option<&Path>) {}

    /// Server request: the result to answer with, and what to do.
    fn request(&self, _method: &str, _params: &Value) -> Option<(Value, Vec<Effect>)> {
        None
    }

    /// Server notification: what to do, or None if it is not this adapter's.
    fn notification(&self, _method: &str, _params: &Value) -> Option<Vec<Effect>> {
        None
    }

    /// User commands: listed per buffer.
    fn commands(&self) -> &'static [UserCommand] {
        &[]
    }

    /// A command in the server's own list that only makes sense with
    /// arguments the server itself supplies, and is not offered to the user.
    fn hides(&self, _command: &str) -> bool {
        false
    }

    /// The request that runs user command `id`: (method, params).
    fn run(&self, _id: &str, _target: &Target) -> Option<(&'static str, Value)> {
        None
    }

    /// Client command: what to do for a command that a code lens or an
    /// action names and that the client runs, or None if the server runs it.
    fn client_command(&self, _id: &str, _arguments: &Value) -> Option<Vec<Effect>> {
        None
    }

    /// What to do with the server's answer to user command `id`.
    fn result(&self, _id: &str, _value: &Value) -> Vec<Effect> {
        vec![]
    }
}

mod eslint;
mod rust_analyzer;

struct Plain;
impl Adapter for Plain {}

/// The adapter a server definition names; none named is the plain one.
pub fn by_name(name: Option<&str>) -> Option<&'static dyn Adapter> {
    match name {
        None => Some(&Plain),
        Some("rust-analyzer") => Some(&rust_analyzer::RustAnalyzer),
        Some("eslint") => Some(&eslint::Eslint),
        Some(_) => None,
    }
}

pub const NAMES: &str = "rust-analyzer, eslint";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names() {
        assert!(by_name(Some("no-such")).is_none());
        assert!(by_name(None).unwrap().commands().is_empty());
        for name in NAMES.split(", ") {
            assert!(by_name(Some(name)).is_some(), "{name}");
        }
        let rust = by_name(Some("rust-analyzer")).unwrap();
        for command in rust.commands() {
            let target = Target {
                uri: "file:///x.rs",
                start: json!({"line": 1, "character": 2}),
            };
            assert!(rust.run(command.id, &target).is_some(), "{}", command.id);
        }
    }
}
