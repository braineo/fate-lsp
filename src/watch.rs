//! File watching for `workspace/didChangeWatchedFiles`.
//!
//! One thread per project root watches every directory that version control
//! does not ignore and reports (path, change type) to the session, which
//! batches them and tells each server about the paths it registered for.

use std::path::{Path, PathBuf};

use globset::{GlobBuilder, GlobMatcher};
use ignore::gitignore::Gitignore;
use notify::event::{EventKind, ModifyKind};
use notify::{RecursiveMode, Watcher};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

use crate::session::Event;

pub const CREATED: u8 = 1;
pub const CHANGED: u8 = 2;
pub const DELETED: u8 = 3;

/// Directories never worth watching, even when no ignore file says so.
const SKIPPED: &[&str] = &[".git", "node_modules", "target", "__pycache__", ".venv"];

fn skipped(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| SKIPPED.contains(&n))
}

/// Watch `dir` and the directories below it. With `found`, also record the
/// files seen: they appeared together with the directory and have no event.
fn add_tree(watcher: &mut impl Watcher, dir: &Path, mut found: Option<&mut Vec<(PathBuf, u8)>>) {
    let walk = ignore::WalkBuilder::new(dir)
        .require_git(false)
        .filter_entry(|e| !skipped(e.path()))
        .build();
    for entry in walk.flatten() {
        if entry.file_type().is_some_and(|t| t.is_dir()) {
            let _ = watcher.watch(entry.path(), RecursiveMode::NonRecursive);
        } else if let Some(found) = found.as_deref_mut() {
            found.push((entry.into_path(), CREATED));
        }
    }
}

/// Start watching `root`. The thread ends with the process.
pub fn watch(root: PathBuf, events: UnboundedSender<Event>) {
    std::thread::spawn(move || {
        let (tx, rx) = std::sync::mpsc::channel();
        let Ok(mut watcher) = notify::recommended_watcher(tx) else {
            return;
        };
        // ponytail: only the root's .gitignore decides about paths created
        // later; nested ignore files are honoured for the initial walk only.
        let ignored = Gitignore::new(root.join(".gitignore")).0;
        let unwanted = |p: &Path| {
            p.ancestors().take_while(|a| *a != root).any(skipped)
                || ignored
                    .matched_path_or_any_parents(p, p.is_dir())
                    .is_ignore()
        };
        add_tree(&mut watcher, &root, None);
        for event in rx.into_iter().flatten() {
            let mut changes = vec![];
            for path in event
                .paths
                .into_iter()
                .filter(|p| p.starts_with(&root) && !unwanted(p))
            {
                let appeared = match event.kind {
                    EventKind::Create(_) => true,
                    EventKind::Modify(ModifyKind::Name(_)) => path.exists(),
                    EventKind::Remove(_) => false,
                    EventKind::Modify(ModifyKind::Metadata(_)) | EventKind::Access(_) => continue,
                    EventKind::Modify(_) if path.is_file() => {
                        changes.push((path, CHANGED));
                        continue;
                    }
                    _ => continue,
                };
                if appeared && path.is_dir() {
                    add_tree(&mut watcher, &path, Some(&mut changes));
                } else {
                    changes.push((path, if appeared { CREATED } else { DELETED }));
                }
            }
            if !changes.is_empty() && events.send(Event::Files(changes)).is_err() {
                break;
            }
        }
    });
}

/// Watch `.vscode/settings.json` in each of `dirs`, whether or not the
/// folder exists yet. The project watcher does not cover these: hidden
/// folders are skipped there, and a repository's settings can sit above a
/// server's root.
pub fn watch_settings(dirs: Vec<PathBuf>, events: UnboundedSender<Event>) {
    std::thread::spawn(move || {
        let (tx, rx) = std::sync::mpsc::channel();
        let Ok(mut watcher) = notify::recommended_watcher(tx) else {
            return;
        };
        for dir in &dirs {
            let _ = watcher.watch(dir, RecursiveMode::NonRecursive);
            let _ = watcher.watch(&dir.join(".vscode"), RecursiveMode::NonRecursive);
        }
        for event in rx.into_iter().flatten() {
            if matches!(event.kind, EventKind::Access(_)) {
                continue;
            }
            for path in event.paths {
                let settings = if path.ends_with(".vscode") {
                    // The folder appeared (or went): its file counts as changed.
                    let _ = watcher.watch(&path, RecursiveMode::NonRecursive);
                    path.join("settings.json")
                } else if path.ends_with(".vscode/settings.json") {
                    path
                } else {
                    continue;
                };
                if events
                    .send(Event::Files(vec![(settings, CHANGED)]))
                    .is_err()
                {
                    return;
                }
            }
        }
    });
}

/// What one server asked to hear about: (matcher, WatchKind bits).
pub type Interests = Vec<(GlobMatcher, u64)>;

/// Compile the watchers of every didChangeWatchedFiles registration.
/// Patterns are matched against absolute paths.
pub fn interests<'a>(registrations: impl Iterator<Item = &'a Value>, root: &Path) -> Interests {
    let mut out = vec![];
    for watcher in
        registrations.flat_map(|options| options["watchers"].as_array().into_iter().flatten())
    {
        let pattern = &watcher["globPattern"];
        let (base, glob) = match pattern.as_str() {
            Some(glob) => (root.to_path_buf(), glob),
            None => {
                // RelativePattern: baseUri is a URI or a WorkspaceFolder.
                let uri = if pattern["baseUri"].is_string() {
                    &pattern["baseUri"]
                } else {
                    &pattern["baseUri"]["uri"]
                };
                match (crate::digest::path_of(uri), pattern["pattern"].as_str()) {
                    (Some(base), Some(glob)) => (PathBuf::from(base), glob),
                    _ => continue,
                }
            }
        };
        let full = if Path::new(glob).is_absolute() {
            glob.to_string()
        } else {
            format!("{}/{glob}", globset::escape(&base.to_string_lossy()))
        };
        if let Ok(glob) = GlobBuilder::new(&full).literal_separator(true).build() {
            // WatchKind: 1 create, 2 change, 4 delete; all three when absent.
            out.push((
                glob.compile_matcher(),
                watcher["kind"].as_u64().unwrap_or(7),
            ));
        }
    }
    out
}

pub fn wanted(interests: &Interests, path: &Path, change: u8) -> bool {
    let bit = 1 << (change - 1);
    interests
        .iter()
        .any(|(glob, kinds)| kinds & bit != 0 && glob.is_match(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn globs_and_kinds() {
        let options = json!({"watchers": [
            {"globPattern": "**/*.rs"},
            {"globPattern": {"baseUri": "file:///proj/sub", "pattern": "*.toml"}, "kind": 4},
            {"globPattern": {"baseUri": {"uri": "file:///other", "name": "o"}, "pattern": "**/{a,b}.json"}, "kind": 1},
        ]});
        let i = interests([&options].into_iter(), Path::new("/proj"));
        assert!(wanted(&i, Path::new("/proj/src/deep/x.rs"), CHANGED));
        assert!(!wanted(&i, Path::new("/elsewhere/x.rs"), CHANGED));
        assert!(wanted(&i, Path::new("/proj/sub/Cargo.toml"), DELETED));
        assert!(!wanted(&i, Path::new("/proj/sub/Cargo.toml"), CHANGED));
        assert!(!wanted(
            &i,
            Path::new("/proj/sub/deeper/Cargo.toml"),
            DELETED
        ));
        assert!(wanted(&i, Path::new("/other/x/b.json"), CREATED));
    }
}
