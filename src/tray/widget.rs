//! What the desktop widget shows: the tray's menu as JSON, in a file that the
//! GNOME Shell extension in `gnome-extension/` reads.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::view::Item;
use crate::fsutil::{create_private_dir, remove_file_if_exists, write_private_json};
use crate::usage::{Level, level};

/// Changes only when the extension must change to read the file.
const VERSION: u32 = 1;

/// The menu `items` written at `now`, as the widget reads them.
pub fn model(items: &[Item], now: i64) -> Value {
    let items: Vec<Value> = items.iter().map(item).collect();
    json!({"version": VERSION, "written_at": now, "items": items})
}

/// An item as the widget draws it. The widget indents by itself, so the
/// menu's leading spaces go.
fn item(item: &Item) -> Value {
    match item {
        Item::Heading(text) => json!({"kind": "heading", "text": text}),
        Item::Account { label, live } => json!({"kind": "account", "text": label, "live": live}),
        Item::Limit {
            left,
            window,
            resets_in,
            ..
        } => json!({
            "kind": "limit",
            "window": window,
            "left": left,
            "level": level_name(i64::from(*left)),
            "resets_in": resets_in,
        }),
        Item::Note(text) => json!({"kind": "note", "text": text.trim_start()}),
        Item::Problem { headline, details } if details.is_empty() => {
            json!({"kind": "problem", "lines": [headline.trim_start()]})
        }
        Item::Problem { details, .. } => json!({"kind": "problem", "lines": details}),
        Item::Separator => json!({"kind": "separator"}),
        Item::Status(text) => json!({"kind": "status", "text": text}),
    }
}

fn level_name(left: i64) -> &'static str {
    match level(left) {
        Level::Low => "low",
        Level::Medium => "medium",
        Level::High => "high",
    }
}

/// The widget's file, and whether the last write of it failed.
pub struct WidgetFile {
    dir: PathBuf,
    failing: bool,
}

impl WidgetFile {
    /// The file under `runtime_dir`, the value of `XDG_RUNTIME_DIR`. None
    /// without an absolute one: the XDG spec says to ignore a relative one.
    pub fn new(runtime_dir: Option<&OsStr>) -> Option<Self> {
        let runtime_dir = Path::new(runtime_dir?);
        runtime_dir.is_absolute().then(|| Self {
            dir: runtime_dir.join("credhop"),
            failing: false,
        })
    }

    fn path(&self) -> PathBuf {
        self.dir.join("widget.json")
    }

    /// Replaces the file with `model`. Returns the error only when the last
    /// write succeeded, so that a lasting failure is reported once.
    pub fn write(&mut self, model: &Value) -> Option<anyhow::Error> {
        let result = create_private_dir(&self.dir)
            .and_then(|()| write_private_json(&self.path(), model))
            .context("cannot write the file of the desktop widget");
        match result {
            Ok(()) => {
                self.failing = false;
                None
            }
            Err(e) => {
                let first = !self.failing;
                self.failing = true;
                first.then_some(e)
            }
        }
    }

    pub fn remove(&self) -> Result<()> {
        remove_file_if_exists(&self.path()).context("cannot remove the file of the desktop widget")
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use serde_json::json;
    use tempfile::TempDir;

    use super::*;

    fn limit(window: &str, left: u8, resets_in: Option<&str>) -> Item {
        Item::Limit {
            label: format!("    {window}  {left}%"),
            left,
            window: window.to_owned(),
            resets_in: resets_in.map(str::to_owned),
        }
    }

    #[test]
    fn the_model_is_the_menu_without_text_bars_or_indentation() {
        let items = [
            Item::Heading("Claude Code".to_owned()),
            Item::Account {
                label: "work · alice@example.com".to_owned(),
                live: true,
            },
            limit("5h", 77, Some("2h13m")),
            limit("7d", 30, None),
            limit("7d Fable", 10, None),
            Item::Account {
                label: "team_b".to_owned(),
                live: false,
            },
            Item::Note("    not checked yet".to_owned()),
            Item::Separator,
            Item::Heading("Codex".to_owned()),
            Item::Problem {
                headline: "error: invalid JSON in /x".to_owned(),
                details: vec![],
            },
            Item::Separator,
            Item::Heading("Antigravity CLI".to_owned()),
            Item::Account {
                label: "home".to_owned(),
                live: true,
            },
            Item::Problem {
                headline: "    error: token refresh failed (HTTP 400)".to_owned(),
                details: vec![
                    "error: token refresh failed (HTTP 400); log".to_owned(),
                    "in again".to_owned(),
                ],
            },
            Item::Separator,
            Item::Status("Last checked 2m ago".to_owned()),
        ];

        assert_eq!(
            model(&items, 1_000_000),
            json!({
                "version": 1,
                "written_at": 1_000_000,
                "items": [
                    {"kind": "heading", "text": "Claude Code"},
                    {"kind": "account", "text": "work · alice@example.com", "live": true},
                    {"kind": "limit", "window": "5h", "left": 77, "level": "high", "resets_in": "2h13m"},
                    {"kind": "limit", "window": "7d", "left": 30, "level": "medium", "resets_in": null},
                    {"kind": "limit", "window": "7d Fable", "left": 10, "level": "low", "resets_in": null},
                    {"kind": "account", "text": "team_b", "live": false},
                    {"kind": "note", "text": "not checked yet"},
                    {"kind": "separator"},
                    {"kind": "heading", "text": "Codex"},
                    {"kind": "problem", "lines": ["error: invalid JSON in /x"]},
                    {"kind": "separator"},
                    {"kind": "heading", "text": "Antigravity CLI"},
                    {"kind": "account", "text": "home", "live": true},
                    {"kind": "problem", "lines": [
                        "error: token refresh failed (HTTP 400); log",
                        "in again",
                    ]},
                    {"kind": "separator"},
                    {"kind": "status", "text": "Last checked 2m ago"},
                ],
            })
        );
    }

    #[test]
    fn the_file_is_under_an_absolute_runtime_dir() {
        assert!(WidgetFile::new(None).is_none());
        assert!(WidgetFile::new(Some(OsStr::new(""))).is_none());
        assert!(WidgetFile::new(Some(OsStr::new("run/user/1000"))).is_none());
        let file = WidgetFile::new(Some(OsStr::new("/run/user/1000"))).unwrap();
        assert_eq!(file.path(), Path::new("/run/user/1000/credhop/widget.json"));
    }

    #[test]
    fn the_file_is_private_replaced_and_removed() {
        let runtime = TempDir::new().unwrap();
        let mut file = WidgetFile::new(Some(runtime.path().as_os_str())).unwrap();

        assert!(file.write(&json!({"version": 1})).is_none());
        assert!(file.write(&json!({"version": 2})).is_none());

        let dir = runtime.path().join("credhop");
        let path = dir.join("widget.json");
        let written: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(written, json!({"version": 2}));
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(&path)), (0o700, 0o600));
        file.remove().unwrap();
        assert!(!path.exists());
        file.remove().unwrap();
    }

    #[test]
    fn a_lasting_write_failure_is_reported_once() {
        let runtime = TempDir::new().unwrap();
        // A file where the directory goes.
        let blocker = runtime.path().join("credhop");
        fs::write(&blocker, "").unwrap();
        let mut file = WidgetFile::new(Some(runtime.path().as_os_str())).unwrap();

        let error = file
            .write(&json!({}))
            .expect("the first failure is reported");
        assert!(
            format!("{error:#}").starts_with("cannot write the file of the desktop widget: "),
            "{error:#}"
        );
        assert!(file.write(&json!({})).is_none());

        fs::remove_file(&blocker).unwrap();
        assert!(file.write(&json!({})).is_none());
        fs::remove_dir_all(&blocker).unwrap();
        fs::write(&blocker, "").unwrap();
        assert!(file.write(&json!({})).is_some());
    }
}
