use crate::results::Fit;
use serde_json::Value;

use crate::wire::{Item, Pos};

pub const MAX_ITEMS: usize = 100;

/// A candidate before truncation, carrying its sort key.
pub struct Candidate {
    pub sort: String,
    pub item: Item,
    pub server: usize,
    /// The server's item, kept for completionItem/resolve.
    pub raw: Value,
}

/// How well `text` matches the typed `pattern`; higher is better, None is no
/// match. A match is a subsequence that starts on the first character, as in
/// VS Code. Every matched character counts; more for the first character,
/// for the start of a word (`push_str`, `pushStr`), for following the
/// previous match directly, and for the same case. A prefix therefore
/// scores highest, and all prefixes of one case score the same, which leaves
/// their order to the server.
fn score(text: &str, pattern: &str) -> Option<u32> {
    let t: Vec<char> = text.chars().collect();
    let p: Vec<char> = pattern.chars().collect();
    let same = |a: char, b: char| a == b || a.to_lowercase().eq(b.to_lowercase());
    let Some(first) = p.first() else {
        return Some(0);
    };
    if !t.first().is_some_and(|c| same(*c, *first)) {
        return None;
    }
    let word_start =
        |i: usize| !t[i - 1].is_alphanumeric() || (t[i - 1].is_lowercase() && t[i].is_uppercase());
    // best[i]: the best score with the pattern so far ending on t[i].
    let mut best = vec![None; t.len()];
    best[0] = Some(9 + u32::from(t[0] == *first));
    for (j, wanted) in p.iter().enumerate().skip(1) {
        let mut next = vec![None; t.len()];
        let mut earlier: Option<u32> = None; // the best that ends before t[i - 1]
        for i in j..t.len() {
            if i >= 2 {
                earlier = earlier.max(best[i - 2]);
            }
            if same(t[i], *wanted) {
                let start = if word_start(i) { 6 } else { 0 };
                let reached =
                    (best[i - 1].map(|s| s + start.max(7))).max(earlier.map(|s| s + start));
                next[i] = reached.map(|s| s + 1 + u32::from(t[i] == *wanted));
            }
        }
        best = next;
    }
    best.into_iter().flatten().max()
}

/// Convert one server's completion result, keeping what matches `prefix`.
/// `position` turns an LSP position into an editor one, and `reach` the end of
/// a range; `start` is where the prefix begins and `end` where the cursor is,
/// `before` the line up to it. `commit` are the server's commit characters for
/// every item.
#[allow(clippy::too_many_arguments)]
pub fn convert(
    result: &Value,
    prefix: &str,
    before: &str,
    server: usize,
    (start, end): (Pos, Pos),
    commit: &Value,
    position: impl Fn(&Value) -> Pos,
    reach: impl Fn(&Value) -> Pos,
) -> (Vec<Candidate>, bool) {
    let (items, incomplete) = match result {
        Value::Array(items) => (items.as_slice(), false),
        Value::Object(_) => (
            result["items"].as_array().map_or(&[][..], Vec::as_slice),
            result["isIncomplete"].as_bool().unwrap_or(false),
        ),
        _ => (&[][..], false),
    };
    // What the list says once for all its items.
    let defaults = &result["itemDefaults"];
    fn first_object(values: [&Value; 3]) -> Option<&Value> {
        values
            .into_iter()
            .find(|v| v.is_object() && v["start"].is_object())
    }
    let candidates = items
        .iter()
        .filter_map(|item| {
            let label = item["label"].as_str()?.trim();
            if label.is_empty() {
                return None;
            }
            let filter = item["filterText"].as_str().unwrap_or(label);
            let edit = &item["textEdit"];
            let insert = edit["newText"]
                .as_str()
                .or(item["textEditText"]
                    .as_str()
                    .filter(|_| defaults["editRange"].is_object()))
                .or(item["insertText"].as_str());
            let format = if item["insertTextFormat"].is_null() {
                &defaults["insertTextFormat"]
            } else {
                &item["insertTextFormat"]
            };
            let snippet = *format == 2 && insert.is_some();
            // An insert/replace edit: text is put in from `insert.start`, and
            // `replace.end` is how far the word under the cursor reaches.
            let range = if edit.is_object() {
                edit
            } else {
                &defaults["editRange"]
            };
            let from = first_object([&range["range"], &range["insert"], range])
                .map(|r| &r["start"])
                .filter(|p| p.is_object())
                .map(&position);
            // An edit that starts before the word (at an opening quote, say)
            // is matched from where it starts, as its filter text is.
            let typed = from
                .filter(|p| p.0 == end.0 && p.1 <= end.1)
                .and_then(|p| before.get(p.1 as usize..))
                .unwrap_or(prefix);
            let score = score(filter, typed)?;
            let from = from.filter(|p| *p != start);
            // A plain edit that reaches past the cursor replaces that text too.
            let whole = !range["replace"].is_object();
            let to = first_object([&range["range"], &range["replace"], range])
                .map(|r| &r["end"])
                .filter(|p| p.is_object())
                .map(&reach)
                .filter(|p| *p > end);
            let commit = [
                &item["commitCharacters"],
                &defaults["commitCharacters"],
                commit,
            ]
            .into_iter()
            .find_map(Value::as_array)
            .map(|chars| chars.iter().filter_map(Value::as_str).collect::<String>())
            .filter(|chars| !chars.is_empty());
            Some(Candidate {
                // Best match first, then the server's order; servers often give a whole
                // group one sortText, and there the shortest name is the closest match.
                sort: format!(
                    "{:05}{}\0{:04}",
                    99_999_u32.saturating_sub(score),
                    item["sortText"].as_str().unwrap_or(label),
                    filter.len()
                ),
                server,
                raw: item.clone(),
                item: Item {
                    label: label.to_string(),
                    kind: item["kind"].as_u64().unwrap_or(0).fit(),
                    detail: item["labelDetails"]["detail"]
                        .as_str()
                        .or(item["detail"].as_str())
                        .map(String::from),
                    insert: insert.filter(|text| *text != label).map(String::from),
                    snippet,
                    from,
                    to,
                    after: None,
                    whole,
                    tail: None,
                    commit,
                },
            })
        })
        .collect();
    (candidates, incomplete)
}

/// Merge candidates from all servers into the bounded list Emacs receives.
pub fn finish(mut candidates: Vec<&Candidate>) -> (Vec<Item>, bool) {
    candidates.sort_by(|a, b| (&a.sort, &a.item.label).cmp(&(&b.sort, &b.item.label)));
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|c| seen.insert(c.item.label.as_str()));
    let truncated = candidates.len() > MAX_ITEMS;
    (
        candidates
            .into_iter()
            .take(MAX_ITEMS)
            .map(|c| c.item.clone())
            .collect(),
        truncated,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const AT: (Pos, Pos) = ((0, 0), (0, 2));

    fn order(labels: &[&str], typed: &str) -> Vec<String> {
        let items: Vec<Value> = labels
            .iter()
            .map(|l| json!({"label": l, "sortText": "x"}))
            .collect();
        let (found, _) = convert(
            &json!(items),
            typed,
            typed,
            0,
            AT,
            &Value::Null,
            |_| (0, 0),
            |_| (0, 0),
        );
        finish(found.iter().collect())
            .0
            .into_iter()
            .map(|i| i.label)
            .collect()
    }

    #[test]
    fn scores_each_character() {
        // A prefix first; then what starts words; then any subsequence.
        assert_eq!(
            order(&["pasta", "push_str", "pushStr", "ps"], "ps"),
            ["ps", "push_str", "pushStr", "pasta"]
        );
        // The same case before the other, and what does not start alike not at all.
        assert_eq!(order(&["Some", "some", "awesome"], "so"), ["some", "Some"]);
        // Characters in a row before the same ones apart.
        assert_eq!(order(&["f_a_b", "fabric"], "fab"), ["fabric", "f_a_b"]);
        assert_eq!(score("żółw", "żw"), Some(12));
    }

    #[test]
    fn edits_and_commit_characters() {
        let position = |p: &Value| -> Pos {
            (
                p["line"].as_u64().unwrap().fit(),
                p["character"].as_u64().unwrap().fit(),
            )
        };
        let at = |a: u32, b: u32| json!({"start": {"line": 0, "character": a}, "end": {"line": 0, "character": b}});
        // An insert/replace edit: the word under the cursor reaches to column 6.
        let result = json!({"itemDefaults": {"commitCharacters": ["."], "insertTextFormat": 2, "editRange": {"insert": at(0, 2), "replace": at(0, 5)}}, "items": [
            {"label": "push", "textEdit": {"newText": "push()", "insert": at(0, 2), "replace": at(0, 6)}, "commitCharacters": ["(", ";"]},
            {"label": "pull", "textEditText": "pull($0)"},
            {"label": "pop", "insertTextFormat": 1, "textEdit": {"newText": "pop", "range": at(1, 2)}},
        ]});
        let (found, _) = convert(
            &result,
            "p",
            "p",
            0,
            ((0, 0), (0, 2)),
            &json!(["!"]),
            position,
            position,
        );
        let items: Vec<&Item> = found.iter().map(|c| &c.item).collect();
        assert_eq!(
            (items[0].to, items[0].commit.as_deref(), items[0].snippet),
            (Some((0, 6)), Some("(;"), true)
        );
        // From the list's defaults: the range, the format and the commit characters.
        assert_eq!(
            (
                items[1].to,
                items[1].commit.as_deref(),
                items[1].insert.as_deref(),
                items[1].snippet
            ),
            (Some((0, 5)), Some("."), Some("pull($0)"), true)
        );
        assert_eq!(
            (items[2].from, items[2].to, items[2].snippet),
            (Some((0, 1)), None, false)
        );
        // An edit that starts at the quote before the word.
        let keys = json!([
            {"label": "scripts", "filterText": "\"scripts\"", "textEdit": {"newText": "\"scripts\"", "range": at(2, 6)}},
            {"label": "name", "filterText": "\"name\"", "textEdit": {"newText": "\"name\"", "range": at(2, 6)}},
        ]);
        let (keys, _) = convert(
            &keys,
            "scr",
            "  \"scr",
            0,
            ((0, 3), (0, 6)),
            &Value::Null,
            position,
            position,
        );
        assert_eq!(
            keys.iter()
                .map(|c| (c.item.label.as_str(), c.item.from))
                .collect::<Vec<_>>(),
            [("scripts", Some((0, 2)))]
        );
        // Without either, the server's commit characters for every item.
        let (plain, _) = convert(
            &json!([{"label": "p"}]),
            "p",
            "p",
            0,
            AT,
            &json!(["!"]),
            position,
            position,
        );
        assert_eq!(plain[0].item.commit.as_deref(), Some("!"));
    }

    #[test]
    fn filters_sorts_and_dedups() {
        let result = json!({"isIncomplete": true, "items": [
            {"label": "push_str", "sortText": "b", "kind": 2},
            {"label": " push", "sortText": "a", "insertText": "push($0)", "insertTextFormat": 2},
            {"label": "pop", "sortText": "0"},
            {"label": "Push", "sortText": "c", "textEdit": {"newText": "Push"}},
            {"nolabel": 1},
        ]});
        let (candidates, incomplete) = convert(
            &result,
            "pu",
            "pu",
            0,
            AT,
            &Value::Null,
            |_| (0, 0),
            |_| (0, 0),
        );
        assert!(incomplete);
        let (other, _) = convert(
            &json!([{"label": "push"}]),
            "pu",
            "pu",
            1,
            AT,
            &Value::Null,
            |_| (0, 0),
            |_| (0, 0),
        );
        let (items, truncated) = finish(candidates.iter().chain(&other).collect());
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["push", "push_str", "Push"]);
        assert_eq!(
            (items[0].insert.as_deref(), items[0].snippet),
            (Some("push($0)"), true)
        );
        assert_eq!(items[2].insert, None);
        assert!(!truncated);
        // Fuzzy: a subsequence starting on the same character, ranked after prefixes.
        let (fuzzy, _) = convert(
            &result,
            "pt",
            "pt",
            0,
            AT,
            &Value::Null,
            |_| (0, 0),
            |_| (0, 0),
        );
        assert_eq!(
            fuzzy
                .iter()
                .map(|c| c.item.label.as_str())
                .collect::<Vec<_>>(),
            ["push_str"]
        );
        // Equal sortText: the shorter name first.
        let tied = json!([{"label": "document_by_path", "sortText": "x"}, {"label": "documents", "sortText": "x"}]);
        let (tied, _) = convert(
            &tied,
            "docu",
            "docu",
            0,
            AT,
            &Value::Null,
            |_| (0, 0),
            |_| (0, 0),
        );
        assert_eq!(finish(tied.iter().collect()).0[0].label, "documents");
    }
}
