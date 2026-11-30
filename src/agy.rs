//! Antigravity CLI (agy) provider. With `AGY_CLI_FORCE_FILE_TOKEN_STORAGE`
//! set, agy keeps its login in `~/.gemini/antigravity-cli/antigravity-oauth-token`;
//! otherwise it uses the OS keyring, which credhop does not support.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde_json::Value;

use crate::fsutil::{create_private_dir, read_json, remove_file_if_exists, write_private_json};
use crate::http::Http;
use crate::lock::Locks;
use crate::provider::{EXPIRY_MARGIN_SECS, Provider};
use crate::time::parse_rfc3339;
use crate::usage::Usage;

/// Why credhop does not query Google's servers about agy accounts.
pub const API_OFF: &str = "credhop does not show agy usage: it would call Google's API as agy";

/// Why switching agy may have no effect.
pub const KEYRING_WARNING: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE is not set, so agy keeps \
    its login in the OS keyring, which credhop does not switch. Set it to 1 and sign in to \
    agy again.";

/// What credhop takes from the environment for agy.
#[derive(Clone, Copy)]
pub struct AgyConfig {
    /// `AGY_CLI_FORCE_FILE_TOKEN_STORAGE` is set: agy keeps its login in the file credhop switches.
    pub file_storage: bool,
}

impl AgyConfig {
    pub fn from_env() -> Self {
        Self {
            file_storage: is_set(std::env::var_os("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")),
        }
    }
}

/// agy's own rule is not known, so any value but an empty one counts.
fn is_set(value: Option<OsString>) -> bool {
    value.is_some_and(|value| !value.is_empty())
}

pub struct Agy {
    dir: PathBuf,
}

impl Agy {
    pub fn new(home: &Path) -> Self {
        Self {
            dir: home.join(".gemini").join("antigravity-cli"),
        }
    }

    fn token_path(&self) -> PathBuf {
        self.dir.join("antigravity-oauth-token")
    }
}

impl Provider for Agy {
    fn read_live(&self) -> Result<Option<Value>> {
        read_json(&self.token_path())
    }

    fn write_live(&self, snapshot: &Value) -> Result<()> {
        create_private_dir(&self.dir)?;
        write_private_json(&self.token_path(), snapshot)
    }

    fn clear_live(&self) -> Result<()> {
        remove_file_if_exists(&self.token_path())
    }

    fn lock_live(&self) -> Result<Locks> {
        // agy takes no lock while it reads or writes its token file.
        Ok(Locks::default())
    }

    fn account_id(&self, snapshot: &Value) -> Option<String> {
        email(snapshot)
    }

    fn refresh_token<'a>(&self, snapshot: &'a Value) -> Option<&'a str> {
        snapshot
            .pointer("/token/refresh_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
    }

    fn display(&self, snapshot: &Value) -> Option<String> {
        email(snapshot)
    }

    fn token_expired(&self, snapshot: &Value, now: i64) -> bool {
        snapshot
            .pointer("/token/expiry")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339)
            .is_some_and(|expiry| expiry <= now + EXPIRY_MARGIN_SECS)
    }

    fn login_expires_at(&self, _snapshot: &Value) -> Option<i64> {
        // The token file records no time limit for the login.
        None
    }

    fn refresh(&self, _snapshot: &Value, _http: &dyn Http, _now: i64) -> Result<Value> {
        bail!(API_OFF)
    }

    fn usage(&self, _snapshot: &Value, _http: &dyn Http) -> Result<Option<Usage>> {
        bail!(API_OFF)
    }
}

/// The Google account agy signed in to.
fn email(snapshot: &Value) -> Option<String> {
    snapshot
        .get("id_token_email")
        .and_then(Value::as_str)
        .filter(|email| !email.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::FakeHttp;
    use serde_json::json;
    use tempfile::tempdir;

    /// 2026-10-17T01:20:00Z, which is 10:20:00 in UTC+9.
    const NOW: i64 = 1_792_200_000;

    fn agy(home: &Path) -> Agy {
        Agy::new(home)
    }

    /// An anonymized token file as agy writes it.
    fn token_file() -> Value {
        json!({
            "token": {
                "access_token": "ya29.a",
                "token_type": "Bearer",
                "refresh_token": "1//r",
                "expiry": "2026-10-17T10:20:00.633493921+09:00",
                "expires_in": 3599,
            },
            "auth_method": "consumer",
            "id_token_email": "alice@gmail.com",
        })
    }

    #[test]
    fn live_round_trip() {
        let home = tempdir().unwrap();
        let agy = agy(home.path());
        assert!(agy.read_live().unwrap().is_none());

        agy.write_live(&token_file()).unwrap();

        assert_eq!(agy.read_live().unwrap(), Some(token_file()));
    }

    #[cfg(unix)]
    #[test]
    fn token_file_is_private() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        let home = tempdir().unwrap();

        agy(home.path()).write_live(&token_file()).unwrap();

        let path = home
            .path()
            .join(".gemini/antigravity-cli/antigravity-oauth-token");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn clear_live_removes_the_token_file() {
        let home = tempdir().unwrap();
        let agy = agy(home.path());
        agy.write_live(&token_file()).unwrap();

        agy.clear_live().unwrap();
        agy.clear_live().unwrap();

        assert!(agy.read_live().unwrap().is_none());
    }

    #[test]
    fn lock_live_takes_no_lock_and_creates_nothing() {
        let home = tempdir().unwrap();

        agy(home.path()).lock_live().unwrap();

        assert!(!home.path().join(".gemini").exists());
    }

    #[test]
    fn account_id_and_display_are_the_email() {
        let agy = agy(Path::new("/unused"));
        let mut file = token_file();
        assert_eq!(agy.account_id(&file).as_deref(), Some("alice@gmail.com"));
        assert_eq!(agy.display(&file).as_deref(), Some("alice@gmail.com"));

        file["id_token_email"] = json!("");

        assert_eq!(agy.account_id(&file), None);
        assert_eq!(agy.display(&json!({})), None);
    }

    #[test]
    fn refresh_token_reads_the_token() {
        let agy = agy(Path::new("/unused"));
        let mut file = token_file();
        assert_eq!(agy.refresh_token(&file), Some("1//r"));

        file["token"]["refresh_token"] = json!("");

        assert_eq!(agy.refresh_token(&file), None);
    }

    #[test]
    fn token_expired_reads_the_expiry_and_its_offset() {
        let agy = agy(Path::new("/unused"));
        let expiring = |expiry: &str| {
            let mut file = token_file();
            file["token"]["expiry"] = json!(expiry);
            file
        };

        assert!(!agy.token_expired(&expiring("2026-10-17T10:21:01.633493921+09:00"), NOW));
        assert!(agy.token_expired(&expiring("2026-10-17T10:21:00.999999999+09:00"), NOW));
        assert!(agy.token_expired(&expiring("2026-10-17T01:00:00Z"), NOW));
        assert!(!agy.token_expired(&expiring("soon"), NOW));
        assert!(!agy.token_expired(&json!({"token": {}}), NOW));
    }

    #[test]
    fn login_expires_at_is_unknown() {
        assert_eq!(
            agy(Path::new("/unused")).login_expires_at(&token_file()),
            None
        );
    }

    #[test]
    fn refresh_and_usage_are_off() {
        let agy = agy(Path::new("/unused"));
        let http = FakeHttp::new(|_| Ok(json!({})));

        let refresh = agy.refresh(&token_file(), &http, NOW).unwrap_err();
        let usage = agy.usage(&token_file(), &http).unwrap_err();

        assert_eq!(refresh.to_string(), API_OFF);
        assert_eq!(usage.to_string(), API_OFF);
        assert!(http.requests().is_empty());
    }

    #[test]
    fn any_value_turns_file_storage_on() {
        assert!(!is_set(None));
        assert!(!is_set(Some(OsString::new())));
        assert!(is_set(Some(OsString::from("1"))));
        assert!(is_set(Some(OsString::from("true"))));
    }
}
