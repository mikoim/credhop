//! What the tray shows: the menu, the value of its icon and the notifications.

use std::collections::HashMap;

use crate::provider::Tool;
use crate::usage::{Usage, Window, bar, format_duration, format_windows, left_percent, resets_in};

/// How many characters wide the bar of a limit line is.
const BAR_CELLS: usize = 20;
/// Where the details of a problem wrap, about as wide as the other lines.
const WRAP_WIDTH: usize = 44;
/// The indent of the lines under an account.
const INDENT: &str = "    ";

/// The last result shown for an account.
#[derive(Debug, Clone, PartialEq)]
pub enum Shown {
    Limits(Usage),
    NoLimits,
    /// The live access token expired; the message says what to do.
    Expired(String),
    Failed(String),
}

/// A tool as the menu shows it.
pub struct ToolView<'a> {
    pub tool: Tool,
    /// Its accounts, or why they could not be read.
    pub accounts: Result<Vec<AccountView<'a>>, String>,
    /// Until when the tool waits after HTTP 429.
    pub retry_at: Option<i64>,
}

/// An account as the menu shows it.
pub struct AccountView<'a> {
    /// The profile name, or `(unsaved)`.
    pub name: &'a str,
    /// The label of the account, such as an email address.
    pub display: Option<String>,
    pub live: bool,
    /// The last result and when it came; None before the first.
    pub shown: Option<(&'a Shown, i64)>,
}

/// A line of the menu.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Heading(String),
    /// An account; `live` puts a check at the one logged in to.
    Account {
        label: String,
        live: bool,
    },
    /// A usage limit, with a ring of `left` percent.
    Limit {
        label: String,
        left: u8,
        /// The label of the window, such as `5h`, for the desktop widget.
        window: String,
        /// The time until the window resets, for the desktop widget.
        resets_in: Option<String>,
    },
    /// A line with a grey ring.
    Note(String),
    /// What went wrong; `details` hold the whole message when it says more.
    Problem {
        headline: String,
        details: Vec<String>,
    },
    Separator,
    Status(String),
}

/// A desktop notification.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub summary: String,
    pub body: String,
}

/// The name of `tool` in headings.
fn product(tool: Tool) -> &'static str {
    match tool {
        Tool::Claude => "Claude Code",
        Tool::Codex => "Codex",
        Tool::Agy => "Antigravity CLI",
    }
}

/// The menu for `tools` at `now`, `last_attempt` being when any account was
/// last asked about.
pub fn menu(tools: &[ToolView], last_attempt: Option<i64>, now: i64) -> Vec<Item> {
    // The labels of the limits are padded so that the bars line up.
    let width = tools
        .iter()
        .flat_map(|tool| tool.accounts.iter().flatten())
        .filter_map(|account| match account.shown {
            Some((Shown::Limits(usage), _)) => Some(usage),
            _ => None,
        })
        .flat_map(|usage| &usage.windows)
        .map(|window| window.label.chars().count())
        .max()
        .unwrap_or(0);
    let mut items = Vec::new();
    for tool in tools {
        let retry_at = tool.retry_at.filter(|&at| at > now);
        let mut heading = product(tool.tool).to_owned();
        if let Some(at) = retry_at {
            heading.push_str(&format!(
                " · rate limited, retrying in {}",
                format_duration(at - now)
            ));
        }
        items.push(Item::Heading(heading));
        match &tool.accounts {
            Err(error) => items.push(problem("", &format!("error: {error}"))),
            Ok(accounts) if accounts.is_empty() => {
                items.push(Item::Note("(no profiles)".to_owned()));
            }
            Ok(accounts) => {
                for account in accounts {
                    items.push(account_line(account, retry_at.is_some(), now));
                    items.extend(account_details(account, width, now));
                }
            }
        }
        items.push(Item::Separator);
    }
    items.push(Item::Status(match last_attempt {
        Some(at) => format!("Last checked {} ago", format_duration(now - at)),
        None => "Not checked yet".to_owned(),
    }));
    items
}

/// `work · alice@example.com`, with how old the result is while `stale`.
fn account_line(account: &AccountView, stale: bool, now: i64) -> Item {
    let mut label = account.name.to_owned();
    if let Some(display) = &account.display {
        label.push_str(&format!(" · {display}"));
    }
    if stale && let Some((_, at)) = account.shown {
        label.push_str(&format!(" · as of {} ago", format_duration(now - at)));
    }
    Item::Account {
        label,
        live: account.live,
    }
}

/// The lines under an account: its limits or what is known instead.
fn account_details(account: &AccountView, width: usize, now: i64) -> Vec<Item> {
    match account.shown {
        None => vec![Item::Note(format!("{INDENT}not checked yet"))],
        Some((Shown::Limits(usage), _)) => usage
            .windows
            .iter()
            .map(|window| limit(window, width, now))
            .collect(),
        Some((Shown::NoLimits, _)) => vec![Item::Note(format!("{INDENT}no subscription limits"))],
        Some((Shown::Expired(message), _)) => vec![problem(INDENT, message)],
        Some((Shown::Failed(message), _)) => vec![problem(INDENT, &format!("error: {message}"))],
    }
}

/// `    5h  ████████████████░░░░  77%  ·  2h13m`, the label padded to `width`.
fn limit(window: &Window, width: usize, now: i64) -> Item {
    let left = left_percent(window);
    let resets_in = resets_in(window, now);
    let mut label = format!(
        "{INDENT}{:<width$}  {} {left:>3}%",
        window.label,
        bar(left, BAR_CELLS, '█', '░')
    );
    if let Some(resets_in) = &resets_in {
        label.push_str(&format!("  ·  {resets_in}"));
    }
    Item::Limit {
        label,
        left: left as u8,
        window: window.label.clone(),
        resets_in,
    }
}

/// A problem: the message up to the first `; ` (what happened) as the
/// headline, and the whole message wrapped as the details when it says more
/// (what to do).
fn problem(indent: &str, message: &str) -> Item {
    match message.split_once("; ") {
        Some((headline, _)) => Item::Problem {
            headline: format!("{indent}{headline}"),
            details: wrap(message, WRAP_WIDTH),
        },
        None => Item::Problem {
            headline: format!("{indent}{message}"),
            details: Vec::new(),
        },
    }
}

/// `text` broken at spaces into lines of at most `width` characters; a longer
/// word gets a line of its own.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split(' ') {
        match lines.last_mut() {
            Some(line) if line.chars().count() + 1 + word.chars().count() <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_owned()),
        }
    }
    lines
}

/// The least left of the live accounts with limits: what the tray icon shows.
pub fn tray_value(tools: &[ToolView]) -> Option<u8> {
    tools
        .iter()
        .flat_map(|tool| tool.accounts.iter().flatten())
        .filter(|account| account.live)
        .filter_map(|account| match account.shown {
            Some((Shown::Limits(usage), _)) => Some(usage.least_left() as u8),
            _ => None,
        })
        .min()
}

/// The low limits notified so far, so that each is notified once.
#[derive(Default)]
pub struct Alerts {
    /// By tool, account and window label, with the reset time of the window.
    sent: HashMap<(Tool, String, String), Option<i64>>,
}

impl Alerts {
    /// The notifications for live accounts with a limit of `threshold` percent
    /// or less left that was not notified since it last reset or recovered.
    /// A limit counts as reset once the reset time recorded when it was
    /// notified has passed and a new reset time is reported; a different reset
    /// time reported earlier is ignored, as servers may vary it from fetch to
    /// fetch.
    pub fn check(&mut self, tools: &[ToolView], threshold: u8, now: i64) -> Vec<Notice> {
        let mut notices = Vec::new();
        for tool in tools {
            for account in tool
                .accounts
                .iter()
                .flatten()
                .filter(|account| account.live)
            {
                // Only a result with limits says whether they recovered.
                let Some((Shown::Limits(usage), _)) = account.shown else {
                    continue;
                };
                let key = |label: &str| (tool.tool, account.name.to_owned(), label.to_owned());
                let mut fresh = false;
                let low: Vec<_> = usage
                    .windows
                    .iter()
                    .filter(|window| left_percent(window) <= i64::from(threshold))
                    .map(|window| {
                        let key = key(&window.label);
                        match self.sent.get(&key) {
                            Some(recorded)
                                if !recorded.is_some_and(|at| {
                                    at <= now
                                        && window.resets_at.is_some_and(|resets_at| resets_at > at)
                                }) =>
                            {
                                (key, *recorded)
                            }
                            _ => {
                                fresh = true;
                                (key, window.resets_at)
                            }
                        }
                    })
                    .collect();
                self.sent.retain(|(sent_tool, name, _), _| {
                    *sent_tool != tool.tool || name != account.name
                });
                self.sent.extend(low);
                if fresh {
                    notices.push(Notice {
                        summary: format!("{} '{}' is low", tool.tool, account.name),
                        body: format_windows(&usage.windows, now),
                    });
                }
            }
        }
        notices
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000_000;

    fn window(label: &str, used_percent: f64, resets_in: Option<i64>) -> Window {
        Window {
            label: label.to_owned(),
            used_percent,
            resets_at: resets_in.map(|seconds| NOW + seconds),
        }
    }

    fn limits(windows: Vec<Window>) -> Shown {
        Shown::Limits(Usage { windows })
    }

    fn account<'a>(
        name: &'a str,
        display: Option<&str>,
        live: bool,
        shown: Option<(&'a Shown, i64)>,
    ) -> AccountView<'a> {
        AccountView {
            name,
            display: display.map(str::to_owned),
            live,
            shown,
        }
    }

    fn tool(tool: Tool, accounts: Vec<AccountView<'_>>) -> ToolView<'_> {
        ToolView {
            tool,
            accounts: Ok(accounts),
            retry_at: None,
        }
    }

    /// A bar of 20 cells with `filled` of them filled.
    fn bar20(filled: usize) -> String {
        format!("{}{}", "█".repeat(filled), "░".repeat(20 - filled))
    }

    #[test]
    fn menu_lists_each_limit_under_its_account() {
        let work = limits(vec![
            window("5h", 23.0, Some(7980)),
            window("7d Fable", 41.0, Some(273_600)),
        ]);
        let personal = limits(vec![window("5h", 0.0, None)]);
        let tools = [tool(
            Tool::Claude,
            vec![
                account(
                    "work",
                    Some("alice@example.com"),
                    true,
                    Some((&work, NOW - 60)),
                ),
                account(
                    "personal",
                    Some("bob@example.com"),
                    false,
                    Some((&personal, NOW - 600)),
                ),
                account("team_b", None, false, None),
            ],
        )];

        assert_eq!(
            menu(&tools, Some(NOW - 120), NOW),
            vec![
                Item::Heading("Claude Code".to_owned()),
                Item::Account {
                    label: "work · alice@example.com".to_owned(),
                    live: true
                },
                Item::Limit {
                    label: format!("    5h        {}  77%  ·  2h13m", bar20(16)),
                    left: 77,
                    window: "5h".to_owned(),
                    resets_in: Some("2h13m".to_owned()),
                },
                Item::Limit {
                    label: format!("    7d Fable  {}  59%  ·  3d4h", bar20(12)),
                    left: 59,
                    window: "7d Fable".to_owned(),
                    resets_in: Some("3d4h".to_owned()),
                },
                Item::Account {
                    label: "personal · bob@example.com".to_owned(),
                    live: false
                },
                Item::Limit {
                    label: format!("    5h        {} 100%", bar20(20)),
                    left: 100,
                    window: "5h".to_owned(),
                    resets_in: None,
                },
                Item::Account {
                    label: "team_b".to_owned(),
                    live: false
                },
                Item::Note("    not checked yet".to_owned()),
                Item::Separator,
                Item::Status("Last checked 2m ago".to_owned()),
            ]
        );
    }

    #[test]
    fn a_rate_limited_tool_says_when_it_retries_and_how_old_its_results_are() {
        let personal = limits(vec![window("5h", 10.0, Some(14_520))]);
        let work = Shown::Failed(
            "token refresh failed (HTTP 400); log in to this account again and run \
             `credhop save codex work --force`"
                .to_owned(),
        );
        let tools = [ToolView {
            tool: Tool::Codex,
            accounts: Ok(vec![
                account(
                    "personal",
                    Some("carol@example.com"),
                    true,
                    Some((&personal, NOW - 1500)),
                ),
                account(
                    "work",
                    Some("dave@example.com"),
                    false,
                    Some((&work, NOW - 60)),
                ),
            ]),
            retry_at: Some(NOW + 600),
        }];

        assert_eq!(
            menu(&tools, Some(NOW - 60), NOW),
            vec![
                Item::Heading("Codex · rate limited, retrying in 10m".to_owned()),
                Item::Account {
                    label: "personal · carol@example.com · as of 25m ago".to_owned(),
                    live: true
                },
                Item::Limit {
                    label: format!("    5h  {}  90%  ·  4h2m", bar20(18)),
                    left: 90,
                    window: "5h".to_owned(),
                    resets_in: Some("4h2m".to_owned()),
                },
                Item::Account {
                    label: "work · dave@example.com · as of 1m ago".to_owned(),
                    live: false
                },
                Item::Problem {
                    headline: "    error: token refresh failed (HTTP 400)".to_owned(),
                    details: vec![
                        "error: token refresh failed (HTTP 400); log".to_owned(),
                        "in to this account again and run `credhop".to_owned(),
                        "save codex work --force`".to_owned(),
                    ],
                },
                Item::Separator,
                Item::Status("Last checked 1m ago".to_owned()),
            ]
        );
    }

    #[test]
    fn a_past_back_off_is_not_shown() {
        let usage = limits(vec![window("5h", 0.0, None)]);
        let tools = [ToolView {
            tool: Tool::Claude,
            accounts: Ok(vec![account("work", None, true, Some((&usage, NOW - 60)))]),
            retry_at: Some(NOW),
        }];

        let items = menu(&tools, None, NOW);

        assert_eq!(items[0], Item::Heading("Claude Code".to_owned()));
        assert_eq!(
            items[1],
            Item::Account {
                label: "work".to_owned(),
                live: true
            }
        );
    }

    #[test]
    fn menu_shows_states_without_limits() {
        let expired = Shown::Expired("access token expired; run claude to refresh it".to_owned());
        let none = Shown::NoLimits;
        let tools = [
            tool(
                Tool::Claude,
                vec![account(
                    "(unsaved)",
                    Some("carol@example.com"),
                    true,
                    Some((&expired, NOW)),
                )],
            ),
            tool(
                Tool::Codex,
                vec![account("apikey", None, false, Some((&none, NOW)))],
            ),
            ToolView {
                tool: Tool::Agy,
                accounts: Err("invalid JSON in /home/u/.gemini/x".to_owned()),
                retry_at: None,
            },
        ];

        assert_eq!(
            menu(&tools, None, NOW),
            vec![
                Item::Heading("Claude Code".to_owned()),
                Item::Account {
                    label: "(unsaved) · carol@example.com".to_owned(),
                    live: true
                },
                Item::Problem {
                    headline: "    access token expired".to_owned(),
                    details: vec![
                        "access token expired; run claude to refresh".to_owned(),
                        "it".to_owned(),
                    ],
                },
                Item::Separator,
                Item::Heading("Codex".to_owned()),
                Item::Account {
                    label: "apikey".to_owned(),
                    live: false
                },
                Item::Note("    no subscription limits".to_owned()),
                Item::Separator,
                Item::Heading("Antigravity CLI".to_owned()),
                Item::Problem {
                    headline: "error: invalid JSON in /home/u/.gemini/x".to_owned(),
                    details: vec![],
                },
                Item::Separator,
                Item::Status("Not checked yet".to_owned()),
            ]
        );
    }

    #[test]
    fn a_tool_without_accounts_says_so() {
        let tools = [tool(Tool::Codex, vec![])];
        assert_eq!(
            menu(&tools, None, NOW)[1],
            Item::Note("(no profiles)".to_owned())
        );
    }

    #[test]
    fn the_icon_shows_the_least_left_of_the_live_accounts() {
        let claude = limits(vec![window("5h", 23.0, None), window("7d", 41.0, None)]);
        let codex = limits(vec![window("5h", 55.0, None)]);
        let low = limits(vec![window("5h", 99.0, None)]);
        let failed = Shown::Failed("x".to_owned());
        let tools = [
            tool(
                Tool::Claude,
                vec![
                    account("work", None, true, Some((&claude, NOW))),
                    account("spare", None, false, Some((&low, NOW))),
                ],
            ),
            tool(
                Tool::Codex,
                vec![account("personal", None, true, Some((&codex, NOW)))],
            ),
        ];

        assert_eq!(tray_value(&tools), Some(45));
        let tools = [tool(
            Tool::Claude,
            vec![account("work", None, true, Some((&failed, NOW)))],
        )];
        assert_eq!(tray_value(&tools), None);
    }

    fn live_claude(shown: &Shown) -> [ToolView<'_>; 1] {
        [tool(
            Tool::Claude,
            vec![account("work", None, true, Some((shown, NOW)))],
        )]
    }

    #[test]
    fn a_low_limit_is_notified_once() {
        let mut alerts = Alerts::default();
        let low = limits(vec![
            window("5h", 92.0, Some(7980)),
            window("7d", 41.0, None),
        ]);

        assert_eq!(
            alerts.check(&live_claude(&low), 10, NOW),
            vec![Notice {
                summary: "claude 'work' is low".to_owned(),
                body: "5h 8% left (resets in 2h13m)  7d 59% left".to_owned(),
            }]
        );
        assert_eq!(alerts.check(&live_claude(&low), 10, NOW), vec![]);
    }

    #[test]
    fn a_limit_is_notified_again_after_it_resets_or_recovers() {
        let mut alerts = Alerts::default();
        let low = limits(vec![window("5h", 92.0, Some(7980))]);
        let reset = limits(vec![window("5h", 95.0, Some(7980 + 18_000))]);
        let recovered = limits(vec![window("5h", 50.0, Some(7980 + 18_000))]);

        assert_eq!(alerts.check(&live_claude(&low), 10, NOW).len(), 1);
        assert_eq!(alerts.check(&live_claude(&low), 10, NOW + 7979), vec![]);
        assert_eq!(alerts.check(&live_claude(&reset), 10, NOW + 7980).len(), 1);
        assert_eq!(alerts.check(&live_claude(&recovered), 10, NOW).len(), 0);
        assert_eq!(alerts.check(&live_claude(&reset), 10, NOW).len(), 1);
    }

    #[test]
    fn a_drifting_reset_time_does_not_notify_again() {
        let mut alerts = Alerts::default();
        let low = limits(vec![window("5h", 92.0, Some(7980))]);
        let drifted = limits(vec![window("5h", 92.0, Some(7985))]);

        assert_eq!(alerts.check(&live_claude(&low), 10, NOW).len(), 1);
        assert_eq!(alerts.check(&live_claude(&drifted), 10, NOW + 300), vec![]);
    }

    #[test]
    fn a_stale_result_after_the_reset_does_not_notify_again() {
        let mut alerts = Alerts::default();
        let low = limits(vec![window("5h", 92.0, Some(7980))]);
        let next = limits(vec![window("5h", 95.0, Some(7980 + 18_000))]);

        assert_eq!(alerts.check(&live_claude(&low), 10, NOW).len(), 1);
        assert_eq!(alerts.check(&live_claude(&low), 10, NOW + 8000), vec![]);
        assert_eq!(alerts.check(&live_claude(&low), 10, NOW + 8060), vec![]);
        assert_eq!(alerts.check(&live_claude(&next), 10, NOW + 8100).len(), 1);
    }

    #[test]
    fn only_fresh_limits_of_live_accounts_count() {
        let mut alerts = Alerts::default();
        let low = limits(vec![window("5h", 92.0, Some(7980))]);
        let failed = Shown::Failed("x".to_owned());
        let spare = [tool(
            Tool::Claude,
            vec![account("spare", None, false, Some((&low, NOW)))],
        )];

        assert_eq!(alerts.check(&spare, 10, NOW), vec![]);
        assert_eq!(alerts.check(&live_claude(&low), 10, NOW).len(), 1);
        // An error in between says nothing about the limit.
        assert_eq!(alerts.check(&live_claude(&failed), 10, NOW), vec![]);
        assert_eq!(alerts.check(&live_claude(&low), 10, NOW), vec![]);
    }
}
