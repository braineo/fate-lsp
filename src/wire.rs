//! The Emacs <-> core protocol: one JSON object per line, tagged by "m".
//! Positions are (line, UTF-8 byte column), which Emacs computes with
//! `position-bytes`; the core converts to whatever each server negotiated.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub type Pos = (u32, u32);

#[derive(Deserialize, Debug)]
#[serde(tag = "m", rename_all = "kebab-case")]
pub enum FromEmacs {
    Open {
        path: String,
        text: String,
        /// Roots pinned in Emacs for this buffer's project.
        #[serde(flatten)]
        pins: crate::config::Pins,
        /// Milliseconds after an edit in which Emacs would not show diagnostics.
        #[serde(default)]
        hold: u64,
    },
    /// The first line in view: its diagnostics are sent before the others.
    View {
        path: String,
        line: u32,
    },
    /// Settings files changed: re-read them and tell the servers.
    SettingsChanged,
    Change {
        path: String,
        version: i32,
        start: Pos,
        end: Pos,
        text: String,
    },
    Close {
        path: String,
    },
    Save {
        path: String,
    },
    /// The user has renamed a file, after `will-rename-files`.
    Renamed {
        from: String,
        to: String,
    },
    Complete {
        path: String,
        version: i32,
        pos: Pos,
        id: u64,
    },
    Describe {
        path: String,
        /// The server Emacs is configured to format this buffer with.
        #[serde(default)]
        formatter: Option<String>,
    },
    /// Ask for a result; answered by a `result` message with the same id.
    Request {
        id: u64,
        path: String,
        version: i32,
        /// With `args`, a `Request` of the session; read there, so that one
        /// it does not know can be answered.
        kind: String,
        #[serde(default)]
        start: Option<Pos>,
        #[serde(default)]
        end: Option<Pos>,
        #[serde(default)]
        args: Value,
    },
    /// Answer to `ask`: the index of the chosen choice, or none.
    Answer {
        id: u64,
        choice: Option<usize>,
    },
    /// Answer to `apply-edit`.
    Applied {
        id: u64,
        ok: bool,
    },
    /// Debugging aid: does the core's copy of the buffer equal `text`?
    Verify {
        path: String,
        text: String,
    },
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Item {
    pub label: String,
    pub kind: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Text to insert when it differs from the label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insert: Option<String>,
    /// `insert` is an LSP snippet.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub snippet: bool,
    /// Where the replaced text starts, when not at the completion's `start`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<Pos>,
    /// Where the word under the cursor ends, when after the cursor: what an
    /// insert/replace edit would replace.
    #[serde(skip)]
    pub to: Option<Pos>,
    /// How many characters after the cursor that is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<usize>,
    /// `to` is the end of a plain edit: what is before it is always replaced.
    #[serde(skip)]
    pub whole: bool,
    /// How many characters after the cursor a plain edit replaces.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tail: Option<usize>,
    /// Characters that accept this candidate and are then typed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Diag {
    pub start: Pos,
    pub end: Pos,
    /// 1 error, 2 warning, 3 info, 4 hint.
    pub sev: u8,
    pub msg: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    /// 1 unnecessary (drawn faded), 2 deprecated (struck out).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<u8>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct ServerInfo {
    pub name: String,
    pub state: &'static str,
    /// The project root this server was started for.
    pub root: String,
}

/// A command the user can run in a buffer.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct CommandInfo {
    pub id: String,
    pub title: String,
    pub server: String,
    /// What Emacs sends with it: "nothing", "position" or "range".
    pub needs: &'static str,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "m", rename_all = "kebab-case")]
pub enum ToEmacs {
    /// Effective state of one buffer: who serves it and what they provide.
    Buffer {
        path: String,
        servers: Vec<ServerInfo>,
        features: Vec<&'static str>,
        triggers: Vec<String>,
        /// Characters after which a signature is asked for.
        #[serde(rename = "signature-triggers")]
        signature_triggers: Vec<String>,
        /// Characters after which the text is to be formatted.
        #[serde(rename = "on-type-triggers")]
        on_type_triggers: Vec<String>,
        commands: Vec<CommandInfo>,
    },
    Completion {
        id: u64,
        path: String,
        version: i32,
        start: Pos,
        items: Vec<Item>,
        incomplete: bool,
    },
    Diagnostics {
        path: String,
        version: i32,
        /// The lines this is about, the last not included; without them, all.
        #[serde(skip_serializing_if = "Option::is_none")]
        lines: Option<(u32, u32)>,
        /// All that each server whose diagnostics changed there has there now.
        changed: Vec<(String, Vec<Diag>)>,
    },
    /// What every server at work is doing: (server, text).
    Progress {
        servers: Vec<(String, String)>,
    },
    Message {
        level: u8,
        text: String,
    },
    /// What a server says about its own state; empty text at level 3 is "fine".
    Status {
        server: String,
        level: u8,
        text: String,
    },
    /// Text to show in a buffer of its own, in the mode of `language` if any.
    ShowText {
        title: String,
        text: String,
        language: &'static str,
    },
    OpenUrl {
        url: String,
    },
    /// A command line to run in `cwd` where its output can be read.
    Run {
        command: Vec<String>,
        cwd: String,
        env: Vec<(String, String)>,
    },
    /// A question; answered with `answer`.
    Ask {
        id: u64,
        question: String,
        choices: Vec<String>,
        /// A server came up with it, not the user: Emacs waits for a pause.
        unprompted: bool,
    },
    /// Places to go to: one is visited, several are listed.
    Goto {
        places: Value,
        /// Emacs goes there; otherwise it only shows the place.
        focus: bool,
    },
    Describe {
        path: String,
        text: String,
    },
    Result {
        id: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        value: Value,
    },
    /// Something the server computes on request is out of date: ask again.
    Refresh {
        kind: &'static str,
    },
    /// Emacs applies `edit` (see results::workspace_edit) and answers `applied`.
    ApplyEdit {
        id: u64,
        label: String,
        edit: Value,
    },
}
