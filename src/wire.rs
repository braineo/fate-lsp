//! The Emacs <-> core protocol: one JSON object per line, tagged by "m".
//! Positions are (line, UTF-8 byte column), which Emacs computes with
//! `position-bytes`; the core converts to whatever each server negotiated.

use serde::{Deserialize, Serialize};

pub type Pos = (u32, u32);

#[derive(Deserialize, Debug)]
#[serde(tag = "m", rename_all = "kebab-case")]
pub enum FromEmacs {
    Open { path: String, text: String },
    Change { path: String, version: i32, start: Pos, end: Pos, text: String },
    Close { path: String },
    Save { path: String },
    Complete { path: String, version: i32, pos: Pos, id: u64 },
    Describe { path: String },
    /// Debugging aid: does the core's copy of the buffer equal `text`?
    Verify { path: String, text: String },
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
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct ServerInfo {
    pub name: String,
    pub state: &'static str,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(tag = "m", rename_all = "kebab-case")]
pub enum ToEmacs {
    /// Effective state of one buffer: who serves it and what they provide.
    Buffer { path: String, servers: Vec<ServerInfo>, features: Vec<&'static str>, triggers: Vec<String> },
    Completion { id: u64, path: String, version: i32, start: Pos, items: Vec<Item>, incomplete: bool },
    Diagnostics { path: String, version: i32, items: Vec<Diag> },
    Progress { server: String, text: Option<String> },
    Message { level: u8, text: String },
    Describe { path: String, text: String },
}
