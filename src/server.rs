//! One language server process: framing, request ids, lifecycle state.
//! All decisions live in the session; this only moves messages.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;

use anyhow::{Context, Result};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::caps::Capabilities;
use crate::config::ServerConfig;
use crate::session::Event;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    Starting,
    Ready,
    Exited,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Starting => "starting",
            State::Ready => "ready",
            State::Exited => "exited",
        }
    }
}

/// What a response to one of our requests is for.
pub enum Pending {
    Initialize,
    Completion,
    Diagnostics { path: String, version: i32 },
    Request { id: u64 },
    Shutdown,
}

pub struct Server {
    pub name: String,
    pub root: PathBuf,
    pub config: ServerConfig,
    pub state: State,
    pub caps: Capabilities,
    /// Server agreed to UTF-8 positions; otherwise UTF-16.
    pub utf8: bool,
    pub pending: HashMap<i64, Pending>,
    /// Recent stderr and window/logMessage lines, kept out of Emacs.
    pub log: VecDeque<String>,
    pub restarts: u32,
    pub adapter: &'static dyn crate::adapter::Adapter,
    /// What the server last said about its own state: (level, text).
    pub status: Option<(u8, String)>,
    /// Requests and notifications nothing here handles, for the report.
    pub unhandled: std::collections::BTreeSet<String>,
    /// Why `root` is this server's root, for the report.
    pub root_why: String,
    /// When this server last died unexpectedly, oldest first.
    pub crashes: Vec<std::time::Instant>,
    /// File changes this server registered to hear about.
    pub interests: crate::watch::Interests,
    next_id: i64,
    tx: UnboundedSender<Value>,
    _child: Child,
}

async fn read_frame<R: AsyncBufRead + Unpin>(reader: &mut R) -> std::io::Result<Option<Vec<u8>>> {
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).await? == 0 {
            return Ok(None);
        }
        let header = line.trim_end();
        if header.is_empty() {
            if let Some(length) = length {
                let mut body = vec![0; length];
                reader.read_exact(&mut body).await?;
                return Ok(Some(body));
            }
        } else if let Some((key, value)) = header.split_once(':')
            && key.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().ok();
        }
    }
}

/// Whether Emacs can expand snippets (`--snippets`). Decides what we advertise.
pub static SNIPPETS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// With FATE_LSP_TRACE set, every message to and from every server goes to stderr.
fn trace(id: usize, direction: &str, body: &str) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("FATE_LSP_TRACE").is_some()) {
        let cut = body.char_indices().nth(400).map_or(body.len(), |(i, _)| i);
        eprintln!("[{id}] {direction} {}", &body[..cut]);
    }
}

impl Server {
    pub fn spawn(
        id: usize,
        name: &str,
        root: PathBuf,
        config: ServerConfig,
        events: UnboundedSender<Event>,
    ) -> Result<Server> {
        let config = config.for_root(&root);
        let adapter = crate::adapter::by_name(config.adapter.as_deref()).with_context(|| {
            format!(
                "no adapter named `{}` (there are: {})",
                config.adapter.as_deref().unwrap_or_default(),
                crate::adapter::NAMES
            )
        })?;
        let mut child = Command::new(&config.command)
            .args(&config.args)
            .current_dir(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("starting `{}`", config.command))?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let mut stderr = BufReader::new(child.stderr.take().expect("piped stderr")).lines();

        let (tx, mut rx) = unbounded_channel::<Value>();
        tokio::spawn(async move {
            while let Some(message) = rx.recv().await {
                let body = message.to_string();
                trace(id, "->", &body);
                let frame = format!("Content-Length: {}\r\n\r\n{}", body.len(), body);
                if stdin.write_all(frame.as_bytes()).await.is_err() || stdin.flush().await.is_err()
                {
                    break;
                }
            }
        });
        let out = events.clone();
        tokio::spawn(async move {
            // JSON is parsed here, off the session task.
            while let Ok(Some(body)) = read_frame(&mut stdout).await {
                trace(id, "<-", &String::from_utf8_lossy(&body));
                match serde_json::from_slice(&body) {
                    Ok(message) => drop(out.send(Event::Server(id, message))),
                    Err(e) => {
                        drop(out.send(Event::ServerLog(id, format!("unparsable message: {e}"))));
                    }
                }
            }
            let _ = out.send(Event::ServerExit(id));
        });
        tokio::spawn(async move {
            while let Ok(Some(line)) = stderr.next_line().await {
                let _ = events.send(Event::ServerLog(id, line));
            }
        });

        let mut server = Server {
            name: name.to_string(),
            root,
            config,
            state: State::Starting,
            caps: Capabilities::default(),
            utf8: false,
            pending: HashMap::new(),
            log: VecDeque::new(),
            restarts: 0,
            adapter,
            status: None,
            unhandled: std::collections::BTreeSet::default(),
            root_why: String::new(),
            crashes: vec![],
            interests: vec![],
            next_id: 0,
            tx,
            _child: child,
        };
        server.initialize();
        Ok(server)
    }

    fn initialize(&mut self) {
        let uri = url::Url::from_file_path(&self.root).map_or_default(String::from);
        let name = self
            .root
            .file_name()
            .map_or_default(|n| n.to_string_lossy().to_string());
        // Advertise only what the core really handles.
        let markup = json!(["markdown", "plaintext"]);
        let mut params = json!({
            "processId": std::process::id(),
            "clientInfo": {"name": "fate-lsp", "version": env!("CARGO_PKG_VERSION")},
            "rootUri": uri,
            "workspaceFolders": [{"uri": uri, "name": name}],
            "initializationOptions": if self.config.initialization_options.is_null() { &self.config.settings } else { &self.config.initialization_options },
            "capabilities": {
                "general": {
                    "positionEncodings": ["utf-8", "utf-16"],
                    "staleRequestSupport": {"cancel": true, "retryOnContentModified": crate::session::retried_methods()},
                },
                "window": {"workDoneProgress": true, "showDocument": {"support": true}, "showMessage": {"messageActionItem": {"additionalPropertiesSupport": true}}},
                "workspace": {
                    "applyEdit": true,
                    "workspaceEdit": {"documentChanges": true, "resourceOperations": ["create", "rename", "delete"], "failureHandling": "abort"},
                    "configuration": true,
                    "workspaceFolders": true,
                    "symbol": {"dynamicRegistration": true},
                    "executeCommand": {"dynamicRegistration": true},
                    "didChangeWatchedFiles": {"dynamicRegistration": true, "relativePatternSupport": true},
                    "diagnostics": {"refreshSupport": true},
                    "inlayHint": {"refreshSupport": true},
                    "codeLens": {"refreshSupport": true},
                    "fileOperations": {"dynamicRegistration": true, "willRename": true, "didRename": true},
                    "semanticTokens": {"refreshSupport": true},
                },
                "textDocument": {
                    "synchronization": {"dynamicRegistration": true, "didSave": true, "willSaveWaitUntil": true},
                    "completion": {
                        "dynamicRegistration": true,
                        "contextSupport": true,
                        "completionList": {"itemDefaults": ["commitCharacters", "editRange", "insertTextFormat"]},
                        "completionItem": {
                            "snippetSupport": SNIPPETS.get().copied().unwrap_or(false),
                            "insertReplaceSupport": true,
                            "commitCharactersSupport": true,
                            "documentationFormat": markup,
                            "labelDetailsSupport": true,
                            "resolveSupport": {"properties": ["documentation", "detail", "additionalTextEdits"]},
                        },
                    },
                    "hover": {"dynamicRegistration": true, "contentFormat": markup},
                    "signatureHelp": {
                        "dynamicRegistration": true,
                        "contextSupport": true,
                        "signatureInformation": {"documentationFormat": markup, "parameterInformation": {"labelOffsetSupport": true}, "activeParameterSupport": true},
                    },
                    "definition": {"dynamicRegistration": true, "linkSupport": true},
                    "declaration": {"dynamicRegistration": true, "linkSupport": true},
                    "typeDefinition": {"dynamicRegistration": true, "linkSupport": true},
                    "implementation": {"dynamicRegistration": true, "linkSupport": true},
                    "references": {"dynamicRegistration": true},
                    // typescript-language-server offers it only to a client that says so.
                    "callHierarchy": {"dynamicRegistration": true},
                    "typeHierarchy": {"dynamicRegistration": true},
                    "codeLens": {"dynamicRegistration": true, "resolveSupport": {"properties": ["command"]}},
                    "foldingRange": {"dynamicRegistration": true, "lineFoldingOnly": true},
                    "selectionRange": {"dynamicRegistration": true},
                    "documentLink": {"dynamicRegistration": true},
                    "onTypeFormatting": {"dynamicRegistration": true},
                    "documentSymbol": {"dynamicRegistration": true, "hierarchicalDocumentSymbolSupport": true},
                    "codeAction": {
                        "dynamicRegistration": true,
                        "codeActionLiteralSupport": {"codeActionKind": {"valueSet": ["", "quickfix", "refactor", "refactor.extract", "refactor.inline", "refactor.rewrite", "source", "source.organizeImports", "source.fixAll"]}},
                        "isPreferredSupport": true,
                        "disabledSupport": true,
                        "dataSupport": true,
                        "resolveSupport": {"properties": ["edit"]},
                    },
                    "formatting": {"dynamicRegistration": true},
                    "rangeFormatting": {"dynamicRegistration": true},
                    "rename": {"dynamicRegistration": true, "prepareSupport": true},
                    "documentHighlight": {"dynamicRegistration": true},
                    "inlayHint": {"dynamicRegistration": true},
                    "semanticTokens": {
                        "dynamicRegistration": true,
                        "requests": {"full": true, "range": true},
                        "formats": ["relative"],
                        "augmentsSyntaxTokens": true,
                        "tokenTypes": ["namespace", "type", "class", "enum", "interface", "struct", "typeParameter", "parameter", "variable", "property", "enumMember", "event", "function", "method", "macro", "keyword", "modifier", "comment", "string", "number", "regexp", "operator", "decorator"],
                        "tokenModifiers": ["declaration", "definition", "readonly", "static", "deprecated", "abstract", "async", "modification", "documentation", "defaultLibrary"],
                    },
                    "publishDiagnostics": {"versionSupport": true, "tagSupport": {"valueSet": [1, 2]}},
                    "diagnostic": {"dynamicRegistration": true, "relatedDocumentSupport": false, "tagSupport": {"valueSet": [1, 2]}},
                },
            },
        });
        let experimental = self.adapter.capabilities();
        if !experimental.is_null() {
            params["capabilities"]["experimental"] = experimental;
        }
        self.request("initialize", params, Pending::Initialize);
    }

    pub fn request(&mut self, method: &str, params: Value, pending: Pending) -> i64 {
        self.next_id += 1;
        self.pending.insert(self.next_id, pending);
        let _ = self.tx.send(
            json!({"jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params}),
        );
        self.next_id
    }

    pub fn notify(&self, method: &str, params: Value) {
        let _ = self
            .tx
            .send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    pub fn respond(&self, id: &Value, result: std::result::Result<Value, (i64, &str)>) {
        let _ = self.tx.send(match result {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, message)) => {
                json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
            }
        });
    }

    /// Forget a request and tell the server to stop working on it.
    pub fn cancel(&mut self, id: i64) {
        if self.pending.remove(&id).is_some() {
            self.notify("$/cancelRequest", json!({"id": id}));
        }
    }

    pub fn log(&mut self, line: String) {
        if self.log.len() >= 200 {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }
}
