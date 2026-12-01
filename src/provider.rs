//! The provider abstraction: one implementation per supported tool.

use std::fmt;
use std::path::Path;

use anyhow::Result;
use clap::ValueEnum;
use serde_json::Value;

use crate::agy::{Agy, AgyConfig};
use crate::claude::Claude;
use crate::codex::Codex;
use crate::http::Http;
use crate::lock::Locks;
use crate::usage::Usage;

/// Access tokens this close to expiring count as expired, so they cannot
/// expire during the request.
pub const EXPIRY_MARGIN_SECS: i64 = 60;

/// A tool whose credentials credhop manages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, ValueEnum)]
pub enum Tool {
    /// Claude Code
    Claude,
    /// Codex
    Codex,
    /// Antigravity CLI
    Agy,
}

impl Tool {
    pub const ALL: [Tool; 3] = [Tool::Claude, Tool::Codex, Tool::Agy];

    pub fn as_str(self) -> &'static str {
        match self {
            Tool::Claude => "claude",
            Tool::Codex => "codex",
            Tool::Agy => "agy",
        }
    }
}

impl fmt::Display for Tool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

/// Reads and writes the live credentials of one tool, and queries the
/// account they belong to.
///
/// Platform-specific storage (files, macOS Keychain, ...) lives behind this trait.
pub trait Provider {
    /// Read the live credentials into a profile snapshot. None if not logged in.
    fn read_live(&self) -> Result<Option<Value>>;
    /// Replace the live credentials with the snapshot.
    fn write_live(&self, snapshot: &Value) -> Result<()>;
    /// Delete the live credentials so the tool asks to log in again.
    fn clear_live(&self) -> Result<()>;
    /// Waits for, then holds until dropped, the locks the tool takes while it
    /// refreshes or writes the live credentials.
    fn lock_live(&self) -> Result<Locks>;
    /// Stable account identifier used to match live credentials to a profile.
    fn account_id(&self, snapshot: &Value) -> Option<String>;
    /// The refresh token in `snapshot`, which no other account shares.
    fn refresh_token<'a>(&self, snapshot: &'a Value) -> Option<&'a str>;
    /// Human-readable label for `status` and `list` (e.g. an email address).
    fn display(&self, snapshot: &Value) -> Option<String>;
    /// Whether the access token in `snapshot` expires within
    /// [`EXPIRY_MARGIN_SECS`] of `now` (Unix seconds); false when unknown.
    fn token_expired(&self, snapshot: &Value, now: i64) -> bool;
    /// When the login in `snapshot` reaches its time limit (Unix seconds),
    /// after which refreshing no longer works; None when unknown.
    fn login_expires_at(&self, snapshot: &Value) -> Option<i64>;
    /// Exchanges the refresh token for new tokens and returns the updated snapshot.
    fn refresh(&self, snapshot: &Value, http: &dyn Http, now: i64) -> Result<Value>;
    /// The subscription usage of the account; None when it has no subscription limits.
    fn usage(&self, snapshot: &Value, http: &dyn Http) -> Result<Option<Usage>>;
}

/// Returns the provider for `tool` rooted at the user's home directory.
pub fn provider_for(tool: Tool, home: &Path, agy: AgyConfig) -> Box<dyn Provider> {
    match tool {
        Tool::Claude => Box::new(Claude::new(home)),
        Tool::Codex => Box::new(Codex::new(home)),
        Tool::Agy => Box::new(Agy::new(home, agy)),
    }
}
