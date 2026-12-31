use serde_json::Value;

use crate::wire::Item;

pub const MAX_ITEMS: usize = 100;

/// A candidate before truncation, carrying its sort key.
pub struct Candidate {
    pub sort: String,
    pub item: Item,
}

/// Convert one server's completion result, keeping what matches `prefix`.
/// Returns the candidates and whether the server said the list is incomplete.
// ponytail: case-insensitive prefix match only, because Emacs's default
// `basic` completion style would drop anything else. Move to fuzzy matching
// together with a matching completion style on the Emacs side.
pub fn convert(result: &Value, prefix: &str) -> (Vec<Candidate>, bool) {
    let (items, incomplete) = match result {
        Value::Array(items) => (items.as_slice(), false),
        Value::Object(_) => (
            result["items"].as_array().map_or(&[][..], Vec::as_slice),
            result["isIncomplete"].as_bool().unwrap_or(false),
        ),
        _ => (&[][..], false),
    };
    let prefix = prefix.to_lowercase();
    let candidates = items
        .iter()
        .filter_map(|item| {
            let label = item["label"].as_str()?.trim();
            if label.is_empty() || !label.to_lowercase().starts_with(&prefix) {
                return None;
            }
            let insert = item["textEdit"]["newText"].as_str().or(item["insertText"].as_str());
            let snippet = item["insertTextFormat"] == 2 && insert.is_some();
            Some(Candidate {
                sort: item["sortText"].as_str().unwrap_or(label).to_string(),
                item: Item {
                    label: label.to_string(),
                    kind: item["kind"].as_u64().unwrap_or(0) as u8,
                    detail: item["detail"].as_str().or(item["labelDetails"]["detail"].as_str()).map(String::from),
                    insert: insert.filter(|text| *text != label).map(String::from),
                    snippet,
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
    (candidates.into_iter().take(MAX_ITEMS).map(|c| c.item.clone()).collect(), truncated)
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
        let (candidates, incomplete) = convert(&result, "pu");
        assert!(incomplete);
        let (other, _) = convert(&json!([{"label": "push"}]), "pu");
        let (items, truncated) = finish(candidates.iter().chain(&other).collect());
        let labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["push", "push_str", "Push"]);
        assert_eq!((items[0].insert.as_deref(), items[0].snippet), (Some("push($0)"), true));
        assert_eq!(items[2].insert, None);
        assert!(!truncated);
    }
}
