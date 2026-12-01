//! When the tray asks the servers about each account.

use std::collections::HashMap;
use std::time::Duration;

use crate::provider::Tool;

/// An account: its tool and profile name, None for the live account when it is not saved.
pub type Key = (Tool, Option<String>);

/// The least time between two requests for the accounts of one tool. The
/// Claude usage endpoint limits requests per IP address, not per account.
const REQUEST_GAP: i64 = 60;
/// How often the accounts not logged in to are asked about, at least.
const OTHERS_INTERVAL: i64 = 30 * 60;
/// The longest wait after HTTP 429 without `Retry-After`.
const MAX_BACKOFF: i64 = 60 * 60;
/// The shortest and the longest wait a `Retry-After` may set.
const MIN_RETRY_AFTER: i64 = 60;
const MAX_RETRY_AFTER: i64 = 24 * 60 * 60;

/// An account of a tool, as read at a tick.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub key: Key,
    pub live: bool,
}

/// How asking about an account went, as far as when to ask again goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempt {
    /// The server answered, or nothing needed asking.
    Answered,
    /// HTTP 429, with the seconds `Retry-After` asked to wait.
    RateLimited { retry_after: Option<u64> },
    /// Any other failure.
    Failed,
}

#[derive(Default)]
struct AccountState {
    last_attempt: Option<i64>,
    /// The tool was just switched to this account.
    switched: bool,
    /// "Refresh now" asked for it.
    forced: bool,
}

#[derive(Default)]
struct ToolState {
    /// The account ID of the live credentials at the last tick.
    live_id: Option<String>,
    last_request: Option<i64>,
    backoff_until: Option<i64>,
    /// HTTP 429s in a row.
    rate_limited: u32,
}

/// When to ask about which account.
pub struct Schedule {
    /// How often the live accounts are asked about, in seconds.
    interval: i64,
    /// How often the other accounts are asked about, in seconds.
    others: i64,
    tools: HashMap<Tool, ToolState>,
    accounts: HashMap<Key, AccountState>,
}

impl Schedule {
    pub fn new(interval: Duration) -> Self {
        let interval = i64::try_from(interval.as_secs()).unwrap_or(i64::MAX);
        Self {
            interval,
            others: interval.max(OTHERS_INTERVAL),
            tools: HashMap::new(),
            accounts: HashMap::new(),
        }
    }

    /// Takes in the accounts of `tool` at `now`, `live_id` being the account
    /// ID of its live credentials, and returns the one to ask about now, if any.
    pub fn pick(
        &mut self,
        tool: Tool,
        accounts: &[Candidate],
        live_id: Option<&str>,
        now: i64,
    ) -> Option<Key> {
        self.accounts
            .retain(|key, _| key.0 != tool || accounts.iter().any(|account| &account.key == key));
        let state = self.tools.entry(tool).or_default();
        let switched = live_id.is_some() && state.live_id.as_deref() != live_id;
        state.live_id = live_id.map(str::to_owned);
        if switched && let Some(live) = accounts.iter().find(|account| account.live) {
            self.accounts.entry(live.key.clone()).or_default().switched = true;
        }

        let state = &self.tools[&tool];
        if state.backoff_until.is_some_and(|until| now < until)
            || state.last_request.is_some_and(|at| now - at < REQUEST_GAP)
        {
            return None;
        }
        accounts
            .iter()
            .filter_map(|account| {
                let state = self.accounts.get(&account.key);
                let rank = self.rank(account, state, now)?;
                Some((rank, state.and_then(|state| state.last_attempt), account))
            })
            .min_by_key(|&(rank, last_attempt, _)| (rank, last_attempt))
            .map(|(_, _, account)| account.key.clone())
    }

    /// How soon `account` is due, lowest first: just switched to, live, never
    /// asked about, then the others. None when it is not due.
    fn rank(&self, account: &Candidate, state: Option<&AccountState>, now: i64) -> Option<u8> {
        let (last_attempt, switched, forced) = state.map_or((None, false, false), |state| {
            (state.last_attempt, state.switched, state.forced)
        });
        let interval = if account.live {
            self.interval
        } else {
            self.others
        };
        if switched {
            Some(0)
        } else if !(forced || last_attempt.is_none_or(|at| now - at >= interval)) {
            None
        } else if account.live {
            Some(1)
        } else if last_attempt.is_none() {
            Some(2)
        } else {
            Some(3)
        }
    }

    /// Records that `key` was asked about at `now`, and how it went.
    pub fn record(&mut self, key: &Key, attempt: Attempt, now: i64) {
        let state = self.tools.entry(key.0).or_default();
        state.last_request = Some(now);
        match attempt {
            Attempt::RateLimited { retry_after } => {
                state.rate_limited += 1;
                let wait = match retry_after {
                    Some(seconds) => i64::try_from(seconds)
                        .unwrap_or(i64::MAX)
                        .clamp(MIN_RETRY_AFTER, MAX_RETRY_AFTER),
                    None => self
                        .interval
                        .saturating_mul(1 << state.rate_limited.min(16))
                        .min(MAX_BACKOFF),
                };
                state.backoff_until = Some(now.saturating_add(wait));
                // The account stays due, to be asked first once the wait is over.
                return;
            }
            Attempt::Answered => state.rate_limited = 0,
            Attempt::Failed => {}
        }
        let account = self.accounts.entry(key.clone()).or_default();
        account.last_attempt = Some(now);
        account.switched = false;
        account.forced = false;
    }

    /// "Refresh now": makes every account asked about a minute ago or longer due.
    pub fn refresh(&mut self, now: i64) {
        for account in self.accounts.values_mut() {
            if account
                .last_attempt
                .is_none_or(|at| now - at >= REQUEST_GAP)
            {
                account.forced = true;
            }
        }
    }

    /// Until when `tool` waits after HTTP 429, if it still does at `now`.
    pub fn backoff_until(&self, tool: Tool, now: i64) -> Option<i64> {
        self.tools
            .get(&tool)?
            .backoff_until
            .filter(|&until| until > now)
    }

    /// When any account was last asked about.
    pub fn last_attempt(&self) -> Option<i64> {
        self.tools
            .values()
            .filter_map(|state| state.last_request)
            .max()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_000_000;

    fn key(name: &str) -> Key {
        (Tool::Claude, Some(name.to_owned()))
    }

    fn live(name: &str) -> Candidate {
        Candidate {
            key: key(name),
            live: true,
        }
    }

    fn other(name: &str) -> Candidate {
        Candidate {
            key: key(name),
            live: false,
        }
    }

    fn schedule() -> Schedule {
        Schedule::new(Duration::from_secs(300))
    }

    /// Picks a Claude account at `now` and records an answer for it; returns its name.
    fn ask(
        s: &mut Schedule,
        accounts: &[Candidate],
        live_id: Option<&str>,
        now: i64,
    ) -> Option<String> {
        let picked = s.pick(Tool::Claude, accounts, live_id, now)?;
        s.record(&picked, Attempt::Answered, now);
        picked.1
    }

    #[test]
    fn asks_about_one_account_a_minute_starting_with_the_live_one() {
        let mut s = schedule();
        let accounts = [other("personal"), live("work")];
        assert_eq!(
            ask(&mut s, &accounts, Some("alice"), NOW).as_deref(),
            Some("work")
        );
        assert_eq!(ask(&mut s, &accounts, Some("alice"), NOW + 59), None);
        assert_eq!(
            ask(&mut s, &accounts, Some("alice"), NOW + 60).as_deref(),
            Some("personal")
        );
        assert_eq!(ask(&mut s, &accounts, Some("alice"), NOW + 120), None);
    }

    #[test]
    fn the_others_get_a_turn_at_the_shortest_interval() {
        let mut s = Schedule::new(Duration::from_secs(120));
        let accounts = [live("work"), other("personal")];
        let picked: Vec<Option<String>> = (0..6)
            .map(|tick| ask(&mut s, &accounts, Some("alice"), NOW + tick * 61))
            .collect();
        assert_eq!(picked[0].as_deref(), Some("work"));
        assert_eq!(picked[1].as_deref(), Some("personal"));
        assert!(
            picked
                .iter()
                .any(|name| name.as_deref() == Some("personal"))
        );
    }

    #[test]
    fn asks_about_the_live_account_every_interval() {
        let mut s = schedule();
        let accounts = [live("work")];
        ask(&mut s, &accounts, Some("alice"), NOW);
        assert_eq!(ask(&mut s, &accounts, Some("alice"), NOW + 299), None);
        assert_eq!(
            ask(&mut s, &accounts, Some("alice"), NOW + 300).as_deref(),
            Some("work")
        );
    }

    #[test]
    fn asks_about_the_others_every_30_minutes_or_the_interval_if_longer() {
        let mut s = schedule();
        let accounts = [other("personal")];
        ask(&mut s, &accounts, None, NOW);
        assert_eq!(ask(&mut s, &accounts, None, NOW + 1799), None);
        assert_eq!(
            ask(&mut s, &accounts, None, NOW + 1800).as_deref(),
            Some("personal")
        );

        let mut s = Schedule::new(Duration::from_secs(7200));
        ask(&mut s, &accounts, None, NOW);
        assert_eq!(ask(&mut s, &accounts, None, NOW + 7199), None);
        assert_eq!(
            ask(&mut s, &accounts, None, NOW + 7200).as_deref(),
            Some("personal")
        );
    }

    #[test]
    fn asks_the_live_account_then_new_ones_then_the_oldest() {
        let mut s = schedule();
        s.record(&key("b"), Attempt::Answered, NOW - 4000);
        s.record(&key("a"), Attempt::Answered, NOW - 3000);
        let accounts = [other("a"), other("b"), other("new"), live("work")];
        assert_eq!(
            ask(&mut s, &accounts, Some("alice"), NOW).as_deref(),
            Some("work")
        );
        assert_eq!(
            ask(&mut s, &accounts, Some("alice"), NOW + 60).as_deref(),
            Some("new")
        );
        assert_eq!(
            ask(&mut s, &accounts, Some("alice"), NOW + 120).as_deref(),
            Some("b")
        );
        assert_eq!(
            ask(&mut s, &accounts, Some("alice"), NOW + 180).as_deref(),
            Some("a")
        );
    }

    #[test]
    fn asks_at_once_about_an_account_switched_to() {
        let mut s = schedule();
        let before = [other("personal"), live("work")];
        ask(&mut s, &before, Some("alice"), NOW);
        ask(&mut s, &before, Some("alice"), NOW + 60);
        let after = [live("personal"), other("work")];
        assert_eq!(
            ask(&mut s, &after, Some("bob"), NOW + 120).as_deref(),
            Some("personal")
        );
    }

    #[test]
    fn tools_are_limited_separately() {
        let mut s = schedule();
        let codex = [Candidate {
            key: (Tool::Codex, Some("work".to_owned())),
            live: true,
        }];
        assert_eq!(
            ask(&mut s, &[live("work")], Some("alice"), NOW).as_deref(),
            Some("work")
        );
        assert!(s.pick(Tool::Codex, &codex, Some("carol"), NOW).is_some());
    }

    #[test]
    fn http_429_waits_twice_as_long_each_time_up_to_an_hour() {
        let mut s = schedule();
        let accounts = [live("work")];
        let mut now = NOW;
        for wait in [600, 1200, 2400, 3600, 3600] {
            let picked = s.pick(Tool::Claude, &accounts, Some("alice"), now).unwrap();
            s.record(&picked, Attempt::RateLimited { retry_after: None }, now);
            assert_eq!(s.backoff_until(Tool::Claude, now), Some(now + wait));
            assert_eq!(
                s.pick(Tool::Claude, &accounts, Some("alice"), now + wait - 1),
                None
            );
            now += wait;
        }
        // An answer starts over.
        assert_eq!(
            ask(&mut s, &accounts, Some("alice"), now).as_deref(),
            Some("work")
        );
        now += 300;
        let picked = s.pick(Tool::Claude, &accounts, Some("alice"), now).unwrap();
        s.record(&picked, Attempt::RateLimited { retry_after: None }, now);
        assert_eq!(s.backoff_until(Tool::Claude, now), Some(now + 600));
    }

    #[test]
    fn retry_after_sets_the_wait_within_a_minute_and_a_day() {
        for (retry_after, wait) in [(30, 60), (600, 600), (7200, 7200), (u64::MAX, 86_400)] {
            let mut s = schedule();
            let picked = s
                .pick(Tool::Claude, &[live("work")], Some("alice"), NOW)
                .unwrap();
            s.record(
                &picked,
                Attempt::RateLimited {
                    retry_after: Some(retry_after),
                },
                NOW,
            );
            assert_eq!(
                s.backoff_until(Tool::Claude, NOW),
                Some(NOW + wait),
                "{retry_after}"
            );
        }
    }

    #[test]
    fn a_rate_limited_account_is_asked_first_after_the_wait() {
        let mut s = schedule();
        let accounts = [other("new"), live("work")];
        let picked = s.pick(Tool::Claude, &accounts, Some("alice"), NOW).unwrap();
        s.record(
            &picked,
            Attempt::RateLimited {
                retry_after: Some(120),
            },
            NOW,
        );
        assert_eq!(
            ask(&mut s, &accounts, Some("alice"), NOW + 120).as_deref(),
            Some("work")
        );
    }

    #[test]
    fn a_failure_is_tried_again_after_the_interval() {
        let mut s = schedule();
        let accounts = [live("work")];
        let picked = s.pick(Tool::Claude, &accounts, Some("alice"), NOW).unwrap();
        s.record(&picked, Attempt::Failed, NOW);
        assert_eq!(s.backoff_until(Tool::Claude, NOW), None);
        assert_eq!(
            s.pick(Tool::Claude, &accounts, Some("alice"), NOW + 299),
            None
        );
        assert!(
            s.pick(Tool::Claude, &accounts, Some("alice"), NOW + 300)
                .is_some()
        );
    }

    #[test]
    fn refresh_asks_again_about_accounts_asked_a_minute_ago_or_longer() {
        let mut s = schedule();
        let accounts = [other("personal"), live("work")];
        ask(&mut s, &accounts, Some("alice"), NOW);
        ask(&mut s, &accounts, Some("alice"), NOW + 60);
        s.refresh(NOW + 90);
        // personal was asked about 30 seconds before, so only work is due.
        assert_eq!(
            ask(&mut s, &accounts, Some("alice"), NOW + 120).as_deref(),
            Some("work")
        );
        assert_eq!(ask(&mut s, &accounts, Some("alice"), NOW + 180), None);
    }

    #[test]
    fn accounts_that_are_gone_are_forgotten() {
        let mut s = schedule();
        ask(&mut s, &[other("personal")], None, NOW);
        assert_eq!(ask(&mut s, &[], None, NOW + 60), None);
        assert_eq!(
            ask(&mut s, &[other("personal")], None, NOW + 120).as_deref(),
            Some("personal")
        );
    }

    #[test]
    fn last_attempt_is_the_latest_request_of_any_tool() {
        let mut s = schedule();
        assert_eq!(s.last_attempt(), None);
        s.record(&key("work"), Attempt::Answered, NOW);
        s.record(
            &(Tool::Codex, None),
            Attempt::RateLimited { retry_after: None },
            NOW + 5,
        );
        assert_eq!(s.last_attempt(), Some(NOW + 5));
    }
}
