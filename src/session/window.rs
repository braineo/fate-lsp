//! window/showMessageRequest and other questions to the user, and work
//! done progress.

use std::time::Duration;

use serde_json::Value;

use super::Session;
use crate::wire::ToEmacs;

const PROGRESS_DELAY: Duration = Duration::from_millis(500);

/// What becomes of the answer to a question.
pub(super) enum Question {
    /// An adapter's: what each choice does.
    Adapter(Vec<Vec<crate::adapter::Effect>>),
    /// The server's own request: its id, and the actions to answer with.
    Server { request: Value, actions: Vec<Value> },
}

impl Session {
    pub(super) fn schedule_progress(&mut self) {
        let servers = self
            .progress
            .iter()
            .map(|(id, text)| (self.servers[*id].name.clone(), text.clone()))
            .collect();
        self.schedule(
            "progress".into(),
            PROGRESS_DELAY,
            ToEmacs::Progress { servers },
        );
    }

    /// Put a question to the user. Emacs always answers, with no choice when
    /// the user quits.
    pub(super) fn ask_user(
        &mut self,
        server: usize,
        question: String,
        choices: Vec<String>,
        unprompted: bool,
        then: Question,
    ) {
        self.next_id += 1;
        self.questions.insert(self.next_id, (server, then));
        self.send(ToEmacs::Ask {
            id: self.next_id,
            question,
            choices,
            unprompted,
        });
    }

    /// window/showMessageRequest: the answer goes back once the user has chosen.
    pub(super) fn show_message_request(&mut self, id: usize, request: &Value, params: &Value) {
        let actions: Vec<Value> = params["actions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|action| action["title"].is_string())
            .cloned()
            .collect();
        if actions.is_empty() {
            // Nothing to choose: a message like any other.
            self.servers[id].respond(request, Ok(Value::Null));
            return self.server_notification(id, "window/showMessage", params);
        }
        let question = format!(
            "{}: {}",
            self.servers[id].name,
            params["message"].as_str().unwrap_or_default()
        );
        let titles = actions
            .iter()
            .filter_map(|action| action["title"].as_str().map(String::from))
            .collect();
        let request = request.clone();
        self.ask_user(
            id,
            question,
            titles,
            true,
            Question::Server { request, actions },
        );
    }
}
