//! `credhop tray`: the usage limits left, in the system tray.

#[cfg(not(target_os = "linux"))]
compile_error!("the tray feature supports only Linux for now");

mod icon;
#[cfg(target_os = "linux")]
mod linux;
mod schedule;
mod view;
mod widget;

use std::collections::HashMap;
use std::fs::{File, TryLockError};
use std::io::Write;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::agy::API_OFF;
use crate::commands::{Ctx, Outcome, Row, expired_token};
use crate::fsutil::{create_private_dir, open_lock_file};
use crate::http::{Http, StatusError};
use crate::provider::Tool;
use crate::store::Store;
use crate::time::format_rfc3339;
#[cfg(target_os = "linux")]
use linux::{Ui, UiEvent, notify};
use schedule::{Attempt, Candidate, Key, Schedule};
use view::{AccountView, Alerts, Item, Notice, Shown, ToolView};
use widget::WidgetFile;

/// How often the tray reads the accounts and redraws.
const TICK: Duration = Duration::from_secs(60);
const NO_TRAY: &str =
    "no system tray is available; waiting (on GNOME, enable the AppIndicator extension)";
const STOPPED: &str = "the tray icon stopped unexpectedly";
const NO_RUNTIME_DIR: &str = "XDG_RUNTIME_DIR is not set; the desktop widget gets nothing to show";

/// Shows the usage limits left of the accounts of `tool`, or of every tool,
/// in the system tray, or without `icon` only notifies, and writes what the
/// desktop widget shows, until the user quits.
pub fn run(
    ctx: &Ctx,
    http: &dyn Http,
    tool: Option<Tool>,
    interval: Duration,
    threshold: u8,
    icon: bool,
) -> Result<()> {
    let tools = tools(ctx, tool)?;
    let _instance = lock_instance(&ctx.store)?;
    let (sender, events) = mpsc::channel();
    let (ui, _idle) = if icon {
        (Some(Ui::spawn(sender)?), None)
    } else {
        // Nothing sends without the icon; holding the sender makes every wait time out.
        (None, Some(sender))
    };
    let mut file = WidgetFile::new(std::env::var_os("XDG_RUNTIME_DIR").as_deref());
    if file.is_none() {
        report(crate::unix_now()?, NO_RUNTIME_DIR);
    }
    let mut monitor = Monitor::new(tools, interval, threshold);
    let mut waiting = false;
    loop {
        let now = crate::unix_now()?;
        if ui.as_ref().is_none_or(Ui::available) {
            waiting = false;
            match monitor.tick(ctx, http, now) {
                Ok(update) => {
                    for error in &update.errors {
                        report(now, &format!("error: {error}"));
                    }
                    for notice in &update.notices {
                        if let Err(e) = notify(notice) {
                            report(now, &format!("error: {e:#}"));
                        }
                    }
                    if let Some(file) = &mut file
                        && let Some(e) = file.write(&widget::model(&update.menu, now))
                    {
                        report(now, &format!("error: {e:#}"));
                    }
                    if let Some(ui) = &ui {
                        ui.show(update.menu, update.value);
                    }
                }
                Err(e) => report(now, &format!("error: {e:#}")),
            }
        } else if !waiting {
            // Asking the servers with no one to see the answers would only use up their limits.
            waiting = true;
            report(now, NO_TRAY);
        }
        match events.recv_timeout(TICK) {
            Ok(UiEvent::Refresh) => monitor.refresh(crate::unix_now()?),
            Ok(UiEvent::Quit) => break,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => bail!(STOPPED),
        }
        if ui.as_ref().is_some_and(Ui::is_closed) {
            bail!(STOPPED);
        }
    }
    if let Some(file) = &file
        && let Err(e) = file.remove()
    {
        report(crate::unix_now()?, &format!("error: {e:#}"));
    }
    if let Some(ui) = ui {
        ui.shutdown();
    }
    Ok(())
}

/// The tools `tool` asks for, picked as `usage` picks them.
fn tools(ctx: &Ctx, tool: Option<Tool>) -> Result<Vec<Tool>> {
    Ok(match tool {
        Some(tool) if !ctx.may_query(tool) => bail!(API_OFF),
        Some(tool) => vec![tool],
        None => Tool::ALL
            .into_iter()
            .filter(|&tool| ctx.may_query(tool))
            .collect(),
    })
}

/// Holds `tray.lock` in the store while the tray runs, so that a second
/// `credhop tray` cannot double the requests.
fn lock_instance(store: &Store) -> Result<File> {
    create_private_dir(store.root())?;
    let path = store.root().join("tray.lock");
    let file = open_lock_file(&path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => bail!("credhop tray is already running"),
        Err(TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("failed to lock {}", path.display()))
        }
    }
}

/// Writes `message` to stderr after the time, as `auto --watch` does.
fn report(now: i64, message: &str) {
    // A tray started at login may have nowhere to write to.
    let _ = writeln!(std::io::stderr(), "{} {message}", format_rfc3339(now));
}

/// What a tick has the tray show.
pub struct Update {
    pub menu: Vec<Item>,
    /// The least left of the live accounts, for the icon.
    pub value: Option<u8>,
    pub notices: Vec<Notice>,
    /// Failures to report on stderr.
    pub errors: Vec<String>,
}

/// The accounts of the tools shown, from tick to tick.
pub struct Monitor {
    tools: Vec<Tool>,
    threshold: u8,
    schedule: Schedule,
    /// The last result of each account and when it came.
    results: HashMap<Key, (Shown, i64)>,
    alerts: Alerts,
}

fn key(row: &Row) -> Key {
    (row.tool, row.name.clone())
}

impl Monitor {
    pub fn new(tools: Vec<Tool>, interval: Duration, threshold: u8) -> Self {
        Self {
            tools,
            threshold,
            schedule: Schedule::new(interval),
            results: HashMap::new(),
            alerts: Alerts::default(),
        }
    }

    /// "Refresh now".
    pub fn refresh(&mut self, now: i64) {
        self.schedule.refresh(now);
    }

    /// Reads the accounts, asks about those due, and returns what to show.
    pub fn tick(&mut self, ctx: &Ctx, http: &dyn Http, now: i64) -> Result<Update> {
        // Held from reading the rows to the end of the fetch, as `usage` holds
        // it, so that no other credhop refreshes a profile in between and
        // leaves the tray with a spent refresh token.
        let _lock = ctx.store.lock()?;
        let mut tools = Vec::new();
        let mut due = Vec::new();
        for &tool in &self.tools {
            let rows = ctx.usage_rows(tool, None).map_err(|e| format!("{e:#}"));
            if let Ok(rows) = &rows {
                let provider = ctx.provider(tool);
                let live_id = rows
                    .iter()
                    .find(|row| row.live)
                    .and_then(|row| provider.account_id(&row.snapshot));
                let candidates: Vec<Candidate> = rows
                    .iter()
                    .map(|row| Candidate {
                        key: key(row),
                        live: row.live,
                    })
                    .collect();
                self.results.retain(|result, _| {
                    result.0 != tool || candidates.iter().any(|c| &c.key == result)
                });
                if let Some(picked) = self
                    .schedule
                    .pick(tool, &candidates, live_id.as_deref(), now)
                {
                    due.extend(rows.iter().find(|row| key(row) == picked).cloned());
                }
            }
            tools.push((tool, rows));
        }

        let mut errors = Vec::new();
        for (row, outcome) in due.iter().zip(ctx.fetch_usages(&due, http, now)) {
            let key = key(row);
            let shown = match outcome {
                Outcome::Limits(usage) => Shown::Limits(usage),
                Outcome::NoLimits => Shown::NoLimits,
                Outcome::Expired => Shown::Expired(expired_token(row.tool)),
                Outcome::Failed(e) => {
                    errors.push(format!("{} '{}': {e:#}", row.tool, row.shown_name()));
                    // The account keeps its last result: 429 says nothing about it.
                    if let Some(status) = e.downcast_ref::<StatusError>()
                        && status.status == 429
                    {
                        let retry_after = status.retry_after;
                        self.schedule
                            .record(&key, Attempt::RateLimited { retry_after }, now);
                        continue;
                    }
                    self.schedule.record(&key, Attempt::Failed, now);
                    self.results
                        .insert(key, (Shown::Failed(format!("{e:#}")), now));
                    continue;
                }
            };
            self.schedule.record(&key, Attempt::Answered, now);
            self.results.insert(key, (shown, now));
        }

        let views: Vec<ToolView> = tools
            .iter()
            .map(|(tool, rows)| ToolView {
                tool: *tool,
                retry_at: self.schedule.backoff_until(*tool, now),
                accounts: rows
                    .as_ref()
                    .map(|rows| {
                        rows.iter()
                            .map(|row| AccountView {
                                name: row.shown_name(),
                                display: ctx.provider(row.tool).display(&row.snapshot),
                                live: row.live,
                                shown: self.results.get(&key(row)).map(|(shown, at)| (shown, *at)),
                            })
                            .collect()
                    })
                    .map_err(Clone::clone),
            })
            .collect();
        Ok(Update {
            menu: view::menu(&views, self.schedule.last_attempt(), now),
            value: view::tray_value(&views),
            notices: self.alerts.check(&views, self.threshold, now),
            errors,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::{Value, json};
    use tempfile::TempDir;

    use super::*;
    use crate::agy::{AgyConfig, OAuthClient};
    use crate::commands::save;
    use crate::http::fake::FakeHttp;
    use crate::store::Store;
    use crate::time::format_rfc3339;

    const NOW: i64 = 1_792_200_000;
    const INTERVAL: Duration = Duration::from_secs(300);
    const CLAUDE_TOKEN: &str = "https://platform.claude.com/v1/oauth/token";

    fn agy_version() -> Result<String> {
        Ok("1.5.18".to_owned())
    }

    fn agy_client() -> Result<OAuthClient> {
        Ok(OAuthClient {
            id: "agy-client-id".to_owned(),
            secret: "agy-client-secret".to_owned(),
        })
    }

    fn setup() -> (TempDir, Ctx) {
        let home = TempDir::new().unwrap();
        let ctx = Ctx {
            store: Store::new(home.path().join("data")),
            home: home.path().to_path_buf(),
            agy: AgyConfig {
                file_storage: true,
                keyring: None,
                api: false,
                version: agy_version,
                client: agy_client,
            },
        };
        (home, ctx)
    }

    /// Simulates Claude Code being logged in as `user` with access token `token`.
    fn login_claude(ctx: &Ctx, user: &str, token: &str) {
        fs::create_dir_all(ctx.home.join(".claude")).unwrap();
        let credentials = json!({"claudeAiOauth": {
            "accessToken": token,
            "refreshToken": format!("refresh-{token}"),
        }});
        fs::write(
            ctx.home.join(".claude/.credentials.json"),
            credentials.to_string(),
        )
        .unwrap();
        let config = json!({
            "numStartups": 1,
            "oauthAccount": {"accountUuid": user, "emailAddress": format!("{user}@example.com")},
        });
        fs::write(ctx.home.join(".claude.json"), config.to_string()).unwrap();
    }

    /// Logs Claude Code in as `user` and saves it as the profile `name`.
    fn save_claude(ctx: &Ctx, name: &str, user: &str, token: &str) {
        login_claude(ctx, user, token);
        save(ctx, Tool::Claude, name, false, &mut Vec::new()).unwrap();
    }

    /// A Claude usage response with one 5-hour window.
    fn session_usage(percent: u32, resets_in: i64) -> Value {
        json!({"limits": [
            {"group": "session", "percent": percent, "resets_at": format_rfc3339(NOW + resets_in)},
        ]})
    }

    /// The percentages of the limit lines, in menu order.
    fn lefts(update: &Update) -> Vec<u8> {
        update
            .menu
            .iter()
            .filter_map(|item| match item {
                Item::Limit { left, .. } => Some(*left),
                _ => None,
            })
            .collect()
    }

    fn two_claude_accounts() -> (TempDir, Ctx, FakeHttp) {
        let (home, ctx) = setup();
        save_claude(&ctx, "work", "alice", "a1");
        save_claude(&ctx, "personal", "bob", "b1");
        let http = FakeHttp::new(|request| match request.header("Authorization") {
            Some("Bearer a1") => Ok(session_usage(23, 7980)),
            Some("Bearer b1") => Ok(session_usage(50, 3600)),
            _ => Err(401),
        });
        (home, ctx, http)
    }

    #[test]
    fn ticks_ask_about_the_live_account_first_then_one_more_a_minute() {
        let (_home, ctx, http) = two_claude_accounts();
        let mut monitor = Monitor::new(vec![Tool::Claude], INTERVAL, 10);

        let first = monitor.tick(&ctx, &http, NOW).unwrap();
        assert_eq!(http.requests().len(), 1);
        assert_eq!((lefts(&first), first.value), (vec![50], Some(50)));
        assert!(
            first
                .menu
                .contains(&Item::Note("    not checked yet".to_owned()))
        );

        monitor.tick(&ctx, &http, NOW + 30).unwrap();
        assert_eq!(http.requests().len(), 1);

        let third = monitor.tick(&ctx, &http, NOW + 60).unwrap();
        assert_eq!((http.requests().len(), lefts(&third)), (2, vec![50, 77]));

        monitor.tick(&ctx, &http, NOW + 120).unwrap();
        assert_eq!(http.requests().len(), 2);
    }

    #[test]
    fn a_switch_is_asked_about_at_once() {
        let (_home, ctx, http) = two_claude_accounts();
        let mut monitor = Monitor::new(vec![Tool::Claude], INTERVAL, 10);
        monitor.tick(&ctx, &http, NOW).unwrap();
        monitor.tick(&ctx, &http, NOW + 60).unwrap();

        login_claude(&ctx, "alice", "a1"); // as `credhop use claude work` does
        let update = monitor.tick(&ctx, &http, NOW + 120).unwrap();

        let requests = http.requests();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[2].header("Authorization"), Some("Bearer a1"));
        assert_eq!(update.value, Some(77));
    }

    #[test]
    fn a_tick_becomes_what_the_widget_shows() {
        let (_home, ctx, http) = two_claude_accounts();
        let mut monitor = Monitor::new(vec![Tool::Claude], INTERVAL, 10);

        let update = monitor.tick(&ctx, &http, NOW).unwrap();

        let model = widget::model(&update.menu, NOW);
        assert_eq!(model["written_at"], NOW);
        assert_eq!(
            model["items"][2],
            json!({"kind": "limit", "window": "5h", "left": 50, "level": "high", "resets_in": "1h0m"})
        );
        assert_eq!(
            model["items"][4],
            json!({"kind": "note", "text": "not checked yet"})
        );
    }

    #[test]
    fn http_429_holds_the_tool_back_as_retry_after_asks() {
        let (_home, ctx) = setup();
        save_claude(&ctx, "work", "alice", "a1");
        let http = FakeHttp::new(|_| Err(429)).with_retry_after(600);
        let mut monitor = Monitor::new(vec![Tool::Claude], INTERVAL, 10);

        let update = monitor.tick(&ctx, &http, NOW).unwrap();

        assert_eq!(
            update.menu[0],
            Item::Heading("Claude Code · rate limited, retrying in 10m".to_owned())
        );
        assert_eq!(
            update.errors,
            ["claude 'work': HTTP 429 from api.anthropic.com"]
        );
        assert!(
            update
                .menu
                .contains(&Item::Note("    not checked yet".to_owned()))
        );
        monitor.tick(&ctx, &http, NOW + 599).unwrap();
        assert_eq!(http.requests().len(), 1);
        monitor.tick(&ctx, &http, NOW + 600).unwrap();
        assert_eq!(http.requests().len(), 2);
    }

    #[test]
    fn a_failure_is_shown_and_tried_again_after_the_interval() {
        let (_home, ctx) = setup();
        save_claude(&ctx, "work", "alice", "a1");
        let http = FakeHttp::new(|_| Err(500));
        let mut monitor = Monitor::new(vec![Tool::Claude], INTERVAL, 10);

        let update = monitor.tick(&ctx, &http, NOW).unwrap();

        assert_eq!(update.menu[0], Item::Heading("Claude Code".to_owned()));
        assert!(
            update.menu.contains(&Item::Problem {
                headline: "    error: HTTP 500 from api.anthropic.com".to_owned(),
                details: vec![],
            }),
            "{:?}",
            update.menu
        );
        assert_eq!(
            update.errors,
            ["claude 'work': HTTP 500 from api.anthropic.com"]
        );
        monitor.tick(&ctx, &http, NOW + 299).unwrap();
        assert_eq!(http.requests().len(), 1);
        monitor.tick(&ctx, &http, NOW + 300).unwrap();
        assert_eq!(http.requests().len(), 2);
    }

    #[test]
    fn an_expired_profile_is_refreshed_and_saved() {
        let (_home, ctx) = setup();
        let profile = json!({
            "credentials": {"claudeAiOauth": {
                "accessToken": "a1",
                "refreshToken": "refresh-a1",
                "expiresAt": (NOW - 10) * 1000,
            }},
            "oauthAccount": {"accountUuid": "alice", "emailAddress": "alice@example.com"},
        });
        ctx.store
            .save_profile(Tool::Claude, "work", &profile)
            .unwrap();
        let http = FakeHttp::new(|request| match (request.method, request.url.as_str()) {
            ("POST", CLAUDE_TOKEN) => Ok(json!({
                "access_token": "a2",
                "refresh_token": "refresh-a2",
                "expires_in": 28_800,
            })),
            ("GET", _) if request.header("Authorization") == Some("Bearer a2") => {
                Ok(session_usage(0, 3600))
            }
            _ => Err(500),
        });
        let mut monitor = Monitor::new(vec![Tool::Claude], INTERVAL, 10);

        let update = monitor.tick(&ctx, &http, NOW).unwrap();

        assert_eq!(lefts(&update), [100]);
        let saved = ctx
            .store
            .load_profile(Tool::Claude, "work")
            .unwrap()
            .unwrap();
        assert_eq!(saved["credentials"]["claudeAiOauth"]["accessToken"], "a2");
    }

    #[test]
    fn a_low_live_account_is_notified_once() {
        let (_home, ctx) = setup();
        save_claude(&ctx, "work", "alice", "a1");
        let http = FakeHttp::new(|_| Ok(session_usage(92, 7980)));
        let mut monitor = Monitor::new(vec![Tool::Claude], INTERVAL, 10);

        let first = monitor.tick(&ctx, &http, NOW).unwrap();
        let second = monitor.tick(&ctx, &http, NOW + 60).unwrap();

        assert_eq!(
            first.notices,
            [Notice {
                summary: "claude 'work' is low".to_owned(),
                body: "5h 8% left (resets in 2h13m)".to_owned(),
            }]
        );
        assert!(second.notices.is_empty());
    }

    #[test]
    fn unreadable_accounts_are_shown_as_an_error() {
        let (_home, ctx) = setup();
        fs::create_dir_all(ctx.home.join(".claude")).unwrap();
        fs::write(ctx.home.join(".claude/.credentials.json"), "{").unwrap();
        let http = FakeHttp::new(|_| Err(500));
        let mut monitor = Monitor::new(vec![Tool::Claude], INTERVAL, 10);

        let update = monitor.tick(&ctx, &http, NOW).unwrap();

        assert!(
            matches!(&update.menu[1], Item::Problem { headline, .. } if headline.starts_with("error: invalid JSON in ")),
            "{:?}",
            update.menu
        );
        assert!(http.requests().is_empty());
    }

    #[test]
    fn agy_is_left_out_until_allowed() {
        let (_home, mut ctx) = setup();
        assert_eq!(tools(&ctx, None).unwrap(), [Tool::Claude, Tool::Codex]);
        assert_eq!(tools(&ctx, Some(Tool::Codex)).unwrap(), [Tool::Codex]);
        assert_eq!(
            tools(&ctx, Some(Tool::Agy)).unwrap_err().to_string(),
            API_OFF
        );
        ctx.agy.api = true;
        assert_eq!(tools(&ctx, None).unwrap(), Tool::ALL);
    }

    #[test]
    fn a_second_tray_is_refused() {
        let (_home, ctx) = setup();
        let _first = lock_instance(&ctx.store).unwrap();
        let err = lock_instance(&ctx.store).unwrap_err();
        assert_eq!(err.to_string(), "credhop tray is already running");
    }
}
