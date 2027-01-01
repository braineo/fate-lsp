//! window/showMessageRequest and other questions to the user, and work
//! done progress.

use std::time::Duration;

use serde_json::{Value, json};

use super::Session;
use crate::results::{self, Response, Texts};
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

    /// Show what a URI names: a file, with `range` if given, or a page.
    /// Whether that is something Emacs can show.
    pub(super) fn show_uri(
        &mut self,
        server: usize,
        uri: &str,
        range: &Value,
        focus: bool,
    ) -> bool {
        let Ok(url) = url::Url::parse(uri) else {
            return false;
        };
        match url.scheme() {
            "http" | "https" => self.send(ToEmacs::OpenUrl { url: uri.into() }),
            "file" => {
                let from_fragment = url.fragment().and_then(fragment_position);
                let start = match from_fragment {
                    Some(start) if range.is_null() => start,
                    _ => range["start"].clone(),
                };
                let place = json!({"uri": uri, "range": {"start": start}});
                let places = results::locations(
                    &mut Texts::new(&self.docs),
                    &[Response {
                        server,
                        nth: 0,
                        result: place,
                        utf8: self.servers[server].utf8,
                    }],
                );
                self.send(ToEmacs::Goto { places, focus });
            }
            _ => return false,
        }
        true
    }

    /// window/showDocument. Success says that Emacs was asked to, as there is
    /// nothing a server could do about a file that turns out not to be there.
    pub(super) fn show_document(&mut self, id: usize, request: &Value, params: &Value) {
        let uri = params["uri"].as_str().unwrap_or_default();
        let shown = if params["external"] == true && uri.starts_with("file:") {
            self.send(ToEmacs::OpenUrl { url: uri.into() });
            true
        } else {
            self.show_uri(id, uri, &params["selection"], params["takeFocus"] == true)
        };
        self.servers[id].respond(request, Ok(json!({"success": shown})));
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

/// The position the fragment of a link to a file names: `L12`, `L12,5` or
/// without the L, counted from one, as VS Code reads it.
fn fragment_position(fragment: &str) -> Option<Value> {
    let mut numbers = fragment.trim_start_matches('L').split(',');
    let mut next = || {
        let digits = |c: &char| c.is_ascii_digit();
        let text: String = numbers.next()?.chars().take_while(digits).collect();
        text.parse::<u32>().ok()
    };
    let line = next()?.saturating_sub(1);
    let character = next().unwrap_or(1).saturating_sub(1);
    Some(json!({"line": line, "character": character}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_in_fragments() {
        let at = |line, character| Some(json!({"line": line, "character": character}));
        assert_eq!(fragment_position("L12"), at(11, 0));
        assert_eq!(fragment_position("12,5"), at(11, 4));
        assert_eq!(fragment_position("L3-L9"), at(2, 0));
        assert_eq!(fragment_position("a-heading"), None);
    }
}
