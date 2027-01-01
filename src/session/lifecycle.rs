//! initialize, shutdown, and servers that exit.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::Instant;

use super::window::Question;
use super::{Event, Session};
use crate::server::{Pending, Server, State};

/// VS Code's rule: give up on a server that crashes 5 times within 3 minutes.
const MAX_CRASHES: usize = 4;

const CRASH_WINDOW: Duration = Duration::from_secs(180);

/// How long servers get to answer `shutdown` before they are killed.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

impl Session {
    pub(super) fn initialized(&mut self, id: usize, response: &Value) {
        if !response["error"].is_null() {
            self.message(
                1,
                format!(
                    "{}: initialize failed: {}",
                    self.servers[id].name, response["error"]["message"]
                ),
            );
            // A server may stay alive after refusing: replacing it at the
            // next open is what ends the process.
            self.servers[id].state = State::Exited;
            let paths: Vec<String> = self
                .docs
                .values()
                .filter(|d| d.servers.contains(&id))
                .map(|d| d.path.clone())
                .collect();
            for path in paths {
                self.push_buffer(&path);
            }
            return;
        }
        let server = &mut self.servers[id];
        server.caps.fixed = response["result"]["capabilities"].clone();
        server.utf8 = server.caps.fixed["positionEncoding"] == "utf-8";
        server.state = State::Ready;
        server.notify("initialized", json!({}));
        // Sent even when empty: some servers (pyright) do not start analysing
        // until they have seen one, and every mainstream client sends it.
        let settings = self.resolved_settings(id, None);
        self.servers[id].notify(
            "workspace/didChangeConfiguration",
            json!({"settings": settings}),
        );
        let paths: Vec<String> = self
            .docs
            .values()
            .filter(|d| d.servers.contains(&id))
            .map(|d| d.path.clone())
            .collect();
        for path in paths {
            self.did_open(id, &path);
            self.push_buffer(&path);
        }
    }

    /// Emacs is gone: let servers save their state, as the protocol asks.
    pub(super) async fn shutdown(&mut self, rx: &mut UnboundedReceiver<Event>) {
        let mut waiting = 0;
        for server in self.servers.iter_mut().filter(|s| s.state == State::Ready) {
            server.request("shutdown", Value::Null, Pending::Shutdown);
            waiting += 1;
        }
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while waiting > 0 {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(Event::Server(id, message))) => {
                    let request = message["id"]
                        .as_i64()
                        .filter(|_| message["method"].is_null());
                    if let Some(Pending::Shutdown) =
                        request.and_then(|r| self.servers[id].pending.remove(&r))
                    {
                        self.servers[id].notify("exit", Value::Null);
                        waiting -= 1;
                    }
                }
                Ok(Some(Event::ServerExit(_))) => waiting -= 1,
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
        // Give the writers a moment to flush; whatever is left is killed on drop.
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    pub(super) fn server_exit(&mut self, id: usize) {
        if self.servers[id].state == State::Exited {
            return; // refused to initialize: already said
        }
        let was_ready = self.servers[id].state == State::Ready;
        self.servers[id].state = State::Exited;
        self.servers[id].pending.clear();
        // The next process did not ask what this one asked.
        self.questions
            .retain(|_, (server, q)| *server != id || matches!(q, Question::Adapter(_)));
        if let Some(completion) = &mut self.completion {
            completion.providers.retain(|s| s.server != id);
        }
        let paths: Vec<String> = self
            .docs
            .values()
            .filter(|d| d.servers.contains(&id))
            .map(|d| d.path.clone())
            .collect();
        for path in &paths {
            let doc = self.docs.get_mut(path).expect("listed above");
            doc.opened_on.remove(&id);
            for pulled in [false, true] {
                doc.diagnostics.remove(&(id, pulled));
                doc.raw_diagnostics.remove(&(id, pulled));
            }
            doc.pulling.remove(&id);
            doc.tokens = None;
            self.schedule_diagnostics(path);
        }
        self.unopened_diagnostics
            .retain(|(server, _), _| *server != id);
        self.requests_lost_server(id);
        self.actions.retain(|(server, _)| *server != id);
        if self.progress.remove(&id).is_some() {
            self.schedule_progress();
        }
        let (name, root, config, restarts, mut crashes) = {
            let s = &mut self.servers[id];
            (
                s.name.clone(),
                s.root.clone(),
                s.config.clone(),
                s.restarts,
                std::mem::take(&mut s.crashes),
            )
        };
        crashes.push(std::time::Instant::now());
        crashes.retain(|at| at.elapsed() < CRASH_WINDOW);
        // A server that died during startup would only die again.
        if was_ready && crashes.len() <= MAX_CRASHES && !paths.is_empty() {
            match Server::spawn(id, &name, root, config, self.events.clone()) {
                Ok(mut server) => {
                    server.restarts = restarts + 1;
                    server.crashes = crashes;
                    server.log.extend(std::mem::take(&mut self.servers[id].log));
                    self.servers[id] = server;
                    self.message(2, format!("{name} exited; restarting"));
                }
                Err(e) => self.message(1, format!("{e:#}")),
            }
        } else if was_ready && !paths.is_empty() {
            self.message(1, format!("{name} crashed {} times in 3 minutes and will not be restarted; see M-x fate-lsp-describe", crashes.len()));
        } else {
            self.message(
                1,
                format!("{name} exited; see M-x fate-lsp-describe for its log"),
            );
        }
        for path in &paths {
            self.push_buffer(path);
        }
    }
}
