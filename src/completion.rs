use crate::digest::Fit;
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

/// How well `text` matches what the user typed; lower is better, None is no match.
/// ponytail: three tiers instead of VS Code's per-character fuzzy score.
fn rank(text: &str, prefix: &str, lower_prefix: &str) -> Option<u8> {
    if text.starts_with(prefix) {
        return Some(0);
    }
    let lower = text.to_lowercase();
    if lower.starts_with(lower_prefix) {
        return Some(1);
    }
    // Subsequence match that starts on the same character, like VS Code's.
    let mut chars = lower.chars();
    let mut wanted = lower_prefix.chars();
    let first = wanted.next()?;
    if chars.next()? != first {
        return None;
    }
    wanted.all(|w| chars.any(|c| c == w)).then_some(2)
}

/// Convert one server's completion result, keeping what matches `prefix`.
/// `position` turns an LSP position into an editor one; `start` is where the
/// prefix begins.
pub fn convert(
    result: &Value,
    prefix: &str,
    server: usize,
    start: Pos,
    position: impl Fn(&Value) -> Pos,
) -> (Vec<Candidate>, bool) {
    let (items, incomplete) = match result {
        Value::Array(items) => (items.as_slice(), false),
        Value::Object(_) => (
            result["items"].as_array().map_or(&[][..], Vec::as_slice),
            result["isIncomplete"].as_bool().unwrap_or(false),
        ),
        _ => (&[][..], false),
    };
    let lower_prefix = prefix.to_lowercase();
    let candidates = items
        .iter()
        .filter_map(|item| {
            let label = item["label"].as_str()?.trim();
            if label.is_empty() {
                return None;
            }
            let filter = item["filterText"].as_str().unwrap_or(label);
            let rank = rank(filter, prefix, &lower_prefix)?;
            let insert = item["textEdit"]["newText"]
                .as_str()
                .or(item["insertText"].as_str());
            let snippet = item["insertTextFormat"] == 2 && insert.is_some();
            let from = Some(&item["textEdit"]["range"]["start"])
                .filter(|p| p.is_object())
                .map(&position)
                .filter(|p| *p != start);
            Some(Candidate {
                // Match tier, then the server's order; servers often give a whole
                // group one sortText, and there the shortest name is the closest match.
                sort: format!(
                    "{rank}{}\0{:04}",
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

    #[test]
    fn filters_sorts_and_dedups() {
        let result = json!({"isIncomplete": true, "items": [
            {"label": "push_str", "sortText": "b", "kind": 2},
            {"label": " push", "sortText": "a", "insertText": "push($0)", "insertTextFormat": 2},
            {"label": "pop", "sortText": "0"},
            {"label": "Push", "sortText": "c", "textEdit": {"newText": "Push"}},
            {"nolabel": 1},
        ]});
        let (candidates, incomplete) = convert(&result, "pu", 0, (0, 0), |_| (0, 0));
        assert!(incomplete);
        let (other, _) = convert(&json!([{"label": "push"}]), "pu", 1, (0, 0), |_| (0, 0));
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
        let (fuzzy, _) = convert(&result, "pt", 0, (0, 0), |_| (0, 0));
        assert_eq!(
            fuzzy
                .iter()
                .map(|c| c.item.label.as_str())
                .collect::<Vec<_>>(),
            ["push_str"]
        );
        assert!(fuzzy[0].sort.starts_with('2'));
        // Equal sortText: the shorter name first.
        let tied = json!([{"label": "document_by_path", "sortText": "x"}, {"label": "documents", "sortText": "x"}]);
        let (tied, _) = convert(&tied, "docu", 0, (0, 0), |_| (0, 0));
        assert_eq!(finish(tied.iter().collect()).0[0].label, "documents");
    }
}
