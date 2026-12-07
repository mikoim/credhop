//! Antigravity CLI (agy) provider. agy keeps its login in the OS keyring,
//! or in `~/.gemini/antigravity-cli/antigravity-oauth-token` with
//! `AGY_CLI_FORCE_FILE_TOKEN_STORAGE` set or where there is no keyring.
//! credhop supports the keyring on Linux only.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::fsutil::{create_private_dir, read_json, remove_file_if_exists, write_private_json};
use crate::http::{Http, host};
use crate::keyring::Keyring;
#[cfg(target_os = "linux")]
use crate::keyring::SecretService;
use crate::lock::Locks;
use crate::provider::{EXPIRY_MARGIN_SECS, Provider};
use crate::time::{format_rfc3339, parse_rfc3339};
use crate::usage::{Usage, Window};

const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const LOAD_CODE_ASSIST_URL: &str =
    "https://daily-cloudcode-pa.googleapis.com/v1internal:loadCodeAssist";
const QUOTA_URL: &str =
    "https://daily-cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary";

/// Why credhop does not query Google's servers about agy accounts.
pub const API_OFF: &str =
    "agy usage is off: it calls Google's API as agy; set CREDHOP_AGY_API=1 to allow it";

/// Why switching agy may have no effect.
pub const KEYRING_WARNING: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE is not set, so agy keeps \
    its login in the OS keyring, which credhop switches only on Linux. Set it to 1 and sign \
    in to agy again.";

/// The keyring entry agy keeps its login in, with zalando/go-keyring.
#[cfg(target_os = "linux")]
const KEYRING: Option<&dyn Keyring> = Some(&SecretService::new("gemini", "antigravity"));
#[cfg(not(target_os = "linux"))]
const KEYRING: Option<&dyn Keyring> = None;

/// What credhop takes from the environment for agy.
#[derive(Clone, Copy)]
pub struct AgyConfig {
    /// `AGY_CLI_FORCE_FILE_TOKEN_STORAGE` is set: agy keeps its login in its token file.
    pub file_storage: bool,
    /// The keyring entry agy keeps its login in otherwise; None where credhop
    /// does not support the keyring.
    pub keyring: Option<&'static dyn Keyring>,
    /// `CREDHOP_AGY_API=1`: credhop may call Google's servers as agy.
    pub api: bool,
    /// The version of the installed agy, which the User-Agent names.
    pub version: fn() -> Result<String>,
    /// agy's OAuth client, which refreshes agy's tokens.
    pub client: fn() -> Result<OAuthClient>,
}

impl AgyConfig {
    pub fn from_env() -> Self {
        Self {
            file_storage: is_set(std::env::var_os("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")),
            keyring: KEYRING,
            api: allows_api(std::env::var_os("CREDHOP_AGY_API")),
            version: installed_version,
            client: client_from_env,
        }
    }

    /// Whether credhop can switch where agy keeps its login.
    pub fn switchable(&self) -> bool {
        self.file_storage || self.keyring.is_some()
    }
}

/// agy's own rule is not known, so any value but an empty one counts.
fn is_set(value: Option<OsString>) -> bool {
    value.is_some_and(|value| !value.is_empty())
}

fn allows_api(value: Option<OsString>) -> bool {
    value.is_some_and(|value| value == "1")
}

/// The version of the agy on `PATH`, from `agy --version`.
pub fn installed_version() -> Result<String> {
    let output = Command::new("agy")
        .arg("--version")
        .output()
        .context("could not run `agy --version`")?;
    if !output.status.success() {
        bail!("`agy --version` failed ({})", output.status);
    }
    parse_version(&String::from_utf8_lossy(&output.stdout))
}

/// `1.5.18` from the output of `agy --version`. Only digits and dots go
/// into the User-Agent.
fn parse_version(output: &str) -> Result<String> {
    let version = output.trim();
    let valid = version
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    if !valid {
        bail!("unexpected output from `agy --version`");
    }
    Ok(version.to_owned())
}

/// An OAuth client of Google's.
pub struct OAuthClient {
    pub id: String,
    pub secret: String,
}

/// agy's OAuth client, from `CREDHOP_AGY_CLIENT_ID` and
/// `CREDHOP_AGY_CLIENT_SECRET`. Google gives installed apps a client secret
/// that it does not treat as confidential, and agy ships its own in its
/// binary, but credhop does not ship it.
pub fn client_from_env() -> Result<OAuthClient> {
    client_from(
        std::env::var_os("CREDHOP_AGY_CLIENT_ID"),
        std::env::var_os("CREDHOP_AGY_CLIENT_SECRET"),
    )
}

fn client_from(id: Option<OsString>, secret: Option<OsString>) -> Result<OAuthClient> {
    let read = |name: &str, value: Option<OsString>| {
        value
            .filter(|value| !value.is_empty())
            .and_then(|value| value.into_string().ok())
            .with_context(|| {
                format!(
                    "{name} is not set; set CREDHOP_AGY_CLIENT_ID and \
                    CREDHOP_AGY_CLIENT_SECRET to agy's OAuth client to refresh agy's tokens"
                )
            })
    };
    Ok(OAuthClient {
        id: read("CREDHOP_AGY_CLIENT_ID", id)?,
        secret: read("CREDHOP_AGY_CLIENT_SECRET", secret)?,
    })
}

pub struct Agy {
    dir: PathBuf,
    config: AgyConfig,
}

/// Where agy keeps its login.
enum Storage {
    File,
    Keyring(&'static dyn Keyring),
}

impl Agy {
    pub fn new(home: &Path, config: AgyConfig) -> Self {
        Self {
            dir: home.join(".gemini").join("antigravity-cli"),
            config,
        }
    }

    fn token_path(&self) -> PathBuf {
        self.dir.join("antigravity-oauth-token")
    }

    fn storage(&self) -> Result<Storage> {
        match self.config.keyring {
            // Like agy, use the file where there is no keyring.
            Some(keyring)
                if !self.config.file_storage
                    && keyring
                        .available()
                        .context("failed to reach the OS keyring")? =>
            {
                Ok(Storage::Keyring(keyring))
            }
            _ => Ok(Storage::File),
        }
    }

    /// Fails unless the user allowed credhop to call Google's servers as agy.
    fn check_api(&self) -> Result<()> {
        if !self.config.api {
            bail!(API_OFF);
        }
        Ok(())
    }
}

impl Provider for Agy {
    fn read_live(&self) -> Result<Option<Value>> {
        let keyring = match self.storage()? {
            Storage::File => return read_json(&self.token_path()),
            Storage::Keyring(keyring) => keyring,
        };
        let Some(text) = keyring
            .get()
            .context("failed to read the login of agy from the OS keyring")?
        else {
            return Ok(None);
        };
        let value = serde_json::from_str(&text)
            .context("invalid JSON in the login of agy in the OS keyring")?;
        Ok(Some(value))
    }

    fn write_live(&self, snapshot: &Value) -> Result<()> {
        match self.storage()? {
            Storage::File => {
                create_private_dir(&self.dir)?;
                write_private_json(&self.token_path(), snapshot)
            }
            Storage::Keyring(keyring) => keyring
                .set(&snapshot.to_string())
                .context("failed to write the login of agy to the OS keyring"),
        }
    }

    fn clear_live(&self) -> Result<()> {
        match self.storage()? {
            Storage::File => remove_file_if_exists(&self.token_path()),
            Storage::Keyring(keyring) => keyring
                .delete()
                .context("failed to delete the login of agy from the OS keyring"),
        }
    }

    fn lock_live(&self) -> Result<Locks> {
        // agy takes no lock while it reads or writes its login.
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

    fn refresh(&self, snapshot: &Value, http: &dyn Http, now: i64) -> Result<Value> {
        self.check_api()?;
        let refresh_token = self
            .refresh_token(snapshot)
            .context("no refresh token; log in to this account again")?;
        let client = (self.config.client)()?;
        let response = http.post_form(
            TOKEN_URL,
            &[
                ("client_id", client.id.as_str()),
                ("client_secret", client.secret.as_str()),
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
            ],
        )?;
        let (Some(access_token), Some(expires_in)) = (
            response.get("access_token").and_then(Value::as_str),
            response.get("expires_in").and_then(Value::as_i64),
        ) else {
            bail!("unexpected response from {}", host(TOKEN_URL));
        };
        let mut refreshed = snapshot.clone();
        let token = &mut refreshed["token"];
        token["access_token"] = access_token.into();
        token["expires_in"] = expires_in.into();
        token["expiry"] = format_rfc3339(now + expires_in).into();
        // Google keeps the refresh token unless it returns a new one.
        if let Some(rotated) = response.get("refresh_token").and_then(Value::as_str) {
            token["refresh_token"] = rotated.into();
        }
        Ok(refreshed)
    }

    fn usage(&self, snapshot: &Value, http: &dyn Http) -> Result<Option<Usage>> {
        self.check_api()?;
        let token = snapshot
            .pointer("/token/access_token")
            .and_then(Value::as_str)
            .context("no access token; log in to this account again")?;
        let version = (self.config.version)()?;
        let authorization = format!("Bearer {token}");
        // Google tells agy apart from other clients by the User-Agent, and
        // leaves out the Gemini limits when it names no version.
        let user_agent = format!("antigravity/cli/{version}");
        let headers = [
            ("Authorization", authorization.as_str()),
            ("User-Agent", user_agent.as_str()),
        ];
        let assist = http.post_json(
            LOAD_CODE_ASSIST_URL,
            &headers,
            &json!({"metadata": {"ideType": "ANTIGRAVITY"}}),
        )?;
        let project = assist
            .get("cloudaicompanionProject")
            .and_then(Value::as_str)
            .with_context(|| format!("unexpected response from {}", host(LOAD_CODE_ASSIST_URL)))?;
        let summary = http.post_json(QUOTA_URL, &headers, &json!({"project": project}))?;
        let groups = summary
            .get("groups")
            .and_then(Value::as_array)
            .with_context(|| format!("unexpected response from {}", host(QUOTA_URL)))?;
        let windows: Vec<Window> = groups.iter().flat_map(group_windows).collect();
        Ok((!windows.is_empty()).then_some(Usage { windows }))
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

/// The limits of one group of models, `5h` first, then `7d`, then any others.
fn group_windows(group: &Value) -> Vec<Window> {
    let name = group
        .get("displayName")
        .and_then(Value::as_str)
        .map(short_group_name)
        .unwrap_or_default();
    let mut windows: Vec<(u8, Window)> = group
        .get("buckets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|bucket| {
            let (rank, length) = match bucket.get("window")?.as_str()? {
                "5h" => (0, "5h"),
                "weekly" => (1, "7d"),
                other => (2, other),
            };
            // proto3 JSON leaves out zero values: a missing fraction is a limit used up.
            let left = bucket
                .get("remainingFraction")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let window = Window {
                label: format!("{length} {name}").trim_end().to_owned(),
                used_percent: (1.0 - left) * 100.0,
                resets_at: bucket
                    .get("resetTime")
                    .and_then(Value::as_str)
                    .and_then(parse_rfc3339),
            };
            Some((rank, window))
        })
        .collect();
    windows.sort_by_key(|(rank, _)| *rank);
    windows.into_iter().map(|(_, window)| window).collect()
}

/// `Gemini` from `Gemini Models`: the group name without a trailing ` models`.
fn short_group_name(name: &str) -> &str {
    const SUFFIX: &str = " models";
    match name.len().checked_sub(SUFFIX.len()) {
        Some(at) if name.is_char_boundary(at) && name[at..].eq_ignore_ascii_case(SUFFIX) => {
            &name[..at]
        }
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::fake::{FakeHttp, Payload};
    use crate::keyring::fake::FakeKeyring;
    use crate::usage::Window;
    use tempfile::tempdir;

    /// 2026-10-17T01:20:00Z, which is 10:20:00 in UTC+9.
    const NOW: i64 = 1_792_200_000;

    fn agy_version() -> Result<String> {
        Ok("1.5.18".to_owned())
    }

    fn agy_client() -> Result<OAuthClient> {
        Ok(OAuthClient {
            id: "agy-client-id".to_owned(),
            secret: "agy-client-secret".to_owned(),
        })
    }

    fn config(api: bool) -> AgyConfig {
        AgyConfig {
            file_storage: true,
            keyring: None,
            api,
            version: agy_version,
            client: agy_client,
        }
    }

    /// An Agy that keeps its login in `keyring` unless `file_storage`.
    fn agy_with_keyring(home: &Path, file_storage: bool, keyring: &'static FakeKeyring) -> Agy {
        Agy::new(
            home,
            AgyConfig {
                file_storage,
                keyring: Some(keyring),
                ..config(true)
            },
        )
    }

    fn token_file_path(home: &Path) -> PathBuf {
        home.join(".gemini/antigravity-cli/antigravity-oauth-token")
    }

    /// An Agy whose API is allowed.
    fn agy(home: &Path) -> Agy {
        Agy::new(home, config(true))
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

    #[test]
    fn keyring_round_trip_leaves_the_token_file_alone() {
        let home = tempdir().unwrap();
        let keyring = FakeKeyring::new();
        let agy = agy_with_keyring(home.path(), false, keyring);
        assert!(agy.read_live().unwrap().is_none());

        agy.write_live(&token_file()).unwrap();

        assert_eq!(keyring.secret(), Some(token_file().to_string()));
        assert_eq!(agy.read_live().unwrap(), Some(token_file()));
        assert!(!home.path().join(".gemini").exists());
        agy.clear_live().unwrap();
        agy.clear_live().unwrap();
        assert_eq!(keyring.secret(), None);
        assert!(agy.read_live().unwrap().is_none());
    }

    #[test]
    fn invalid_json_in_the_keyring_fails() {
        let keyring = FakeKeyring::new();
        keyring.set("not json").unwrap();

        let err = agy_with_keyring(Path::new("/unused"), false, keyring)
            .read_live()
            .unwrap_err();

        assert_eq!(
            err.to_string(),
            "invalid JSON in the login of agy in the OS keyring"
        );
    }

    #[test]
    fn forced_file_storage_ignores_the_keyring() {
        let home = tempdir().unwrap();
        let keyring = FakeKeyring::new();
        keyring.set(&token_file().to_string()).unwrap();
        let agy = agy_with_keyring(home.path(), true, keyring);
        assert!(agy.read_live().unwrap().is_none());

        let mut bob = token_file();
        bob["id_token_email"] = json!("bob@gmail.com");
        agy.write_live(&bob).unwrap();

        assert!(token_file_path(home.path()).exists());
        assert_eq!(agy.read_live().unwrap(), Some(bob));
        assert_eq!(keyring.secret(), Some(token_file().to_string()));
        agy.clear_live().unwrap();
        assert!(!token_file_path(home.path()).exists());
        assert_eq!(keyring.secret(), Some(token_file().to_string()));
    }

    #[test]
    fn without_a_keyring_the_token_file_is_used() {
        let home = tempdir().unwrap();
        let agy = agy_with_keyring(home.path(), false, FakeKeyring::unavailable());

        agy.write_live(&token_file()).unwrap();

        assert!(token_file_path(home.path()).exists());
        assert_eq!(agy.read_live().unwrap(), Some(token_file()));
        agy.clear_live().unwrap();
        assert!(!token_file_path(home.path()).exists());
    }

    #[test]
    fn switchable_with_the_token_file_or_a_keyring() {
        let keyring: &'static dyn Keyring = FakeKeyring::new();
        let with = |file_storage, keyring| AgyConfig {
            file_storage,
            keyring,
            ..config(true)
        };

        assert!(with(true, None).switchable());
        assert!(with(false, Some(keyring)).switchable());
        assert!(!with(false, None).switchable());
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
        let agy = Agy::new(Path::new("/unused"), config(false));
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

    #[test]
    fn only_1_allows_the_api() {
        assert!(!allows_api(None));
        assert!(!allows_api(Some(OsString::from("true"))));
        assert!(allows_api(Some(OsString::from("1"))));
    }

    #[test]
    fn versions_are_digits_and_dots() {
        assert_eq!(parse_version("1.5.18\n").unwrap(), "1.5.18");
        for output in ["", "v1.5", "1.5.18 beta", "1..5", "1.5."] {
            assert_eq!(
                parse_version(output).unwrap_err().to_string(),
                "unexpected output from `agy --version`",
                "{output:?}"
            );
        }
    }

    #[test]
    fn refresh_sends_agys_client_and_updates_the_access_token() {
        let http = FakeHttp::new(|_| {
            Ok(json!({
                "access_token": "ya29.b",
                "expires_in": 3599,
                "id_token": "x.y.z",
                "scope": "openid",
                "token_type": "Bearer",
            }))
        });

        let refreshed = agy(Path::new("/unused"))
            .refresh(&token_file(), &http, NOW)
            .unwrap();

        let mut expected = token_file();
        expected["token"]["access_token"] = json!("ya29.b");
        expected["token"]["expires_in"] = json!(3599);
        expected["token"]["expiry"] = json!("2026-10-17T02:19:59Z");
        assert_eq!(refreshed, expected);
        let requests = http.requests();
        assert_eq!(
            (requests[0].method, requests[0].url.as_str()),
            ("POST", "https://oauth2.googleapis.com/token")
        );
        assert_eq!(
            requests[0].payload,
            Payload::Form(vec![
                ("client_id".to_owned(), "agy-client-id".to_owned()),
                ("client_secret".to_owned(), "agy-client-secret".to_owned()),
                ("grant_type".to_owned(), "refresh_token".to_owned()),
                ("refresh_token".to_owned(), "1//r".to_owned()),
            ])
        );
    }

    #[test]
    fn refresh_needs_the_oauth_client_of_agy() {
        fn no_client() -> Result<OAuthClient> {
            client_from(None, None)
        }
        let agy = Agy::new(
            Path::new("/unused"),
            AgyConfig {
                client: no_client,
                ..config(true)
            },
        );
        let http = FakeHttp::new(|_| Ok(json!({"access_token": "ya29.b", "expires_in": 3599})));

        let err = agy.refresh(&token_file(), &http, NOW).unwrap_err();

        assert_eq!(
            err.to_string(),
            "CREDHOP_AGY_CLIENT_ID is not set; set CREDHOP_AGY_CLIENT_ID and \
            CREDHOP_AGY_CLIENT_SECRET to agy's OAuth client to refresh agy's tokens"
        );
        assert!(http.requests().is_empty());
    }

    #[test]
    fn the_oauth_client_needs_both_variables() {
        let client = client_from(Some("id".into()), Some("secret".into())).unwrap();
        assert_eq!(
            (client.id.as_str(), client.secret.as_str()),
            ("id", "secret")
        );

        let err = client_from(Some("id".into()), Some("".into()))
            .err()
            .unwrap();
        assert!(
            err.to_string()
                .starts_with("CREDHOP_AGY_CLIENT_SECRET is not set; "),
            "{err}"
        );
        let err = client_from(None, Some("secret".into())).err().unwrap();
        assert!(
            err.to_string()
                .starts_with("CREDHOP_AGY_CLIENT_ID is not set; "),
            "{err}"
        );
    }

    #[test]
    fn refresh_keeps_a_new_refresh_token() {
        let http = FakeHttp::new(|_| {
            Ok(json!({"access_token": "ya29.b", "expires_in": 3599, "refresh_token": "1//s"}))
        });

        let refreshed = agy(Path::new("/unused"))
            .refresh(&token_file(), &http, NOW)
            .unwrap();

        assert_eq!(refreshed["token"]["refresh_token"], "1//s");
    }

    #[test]
    fn refresh_fails_without_a_refresh_token_or_with_an_unexpected_response() {
        let agy = agy(Path::new("/unused"));
        let http = FakeHttp::new(|_| Ok(json!({"access_token": "ya29.b"})));
        let mut no_refresh_token = token_file();
        no_refresh_token["token"]["refresh_token"] = json!("");

        let err = agy.refresh(&no_refresh_token, &http, NOW).unwrap_err();
        assert_eq!(
            err.to_string(),
            "no refresh token; log in to this account again"
        );
        assert!(http.requests().is_empty());
        let err = agy.refresh(&token_file(), &http, NOW).unwrap_err();
        assert_eq!(
            err.to_string(),
            "unexpected response from oauth2.googleapis.com"
        );
        let no_access_token = FakeHttp::new(|_| Ok(json!({"expires_in": 3599})));
        let err = agy
            .refresh(&token_file(), &no_access_token, NOW)
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "unexpected response from oauth2.googleapis.com"
        );
    }

    /// An anonymized response of the real quota endpoint, with the Claude
    /// and GPT 5-hour limit used up (its `remainingFraction` left out).
    fn quota_summary() -> Value {
        json!({
            "groups": [
                {
                    "buckets": [
                        {"bucketId": "gemini-weekly", "displayName": "Weekly Limit Remaining",
                         "window": "weekly", "resetTime": "2026-10-20T08:00:00Z",
                         "description": "You have used some of your weekly limit.",
                         "remainingFraction": 0.25},
                        {"bucketId": "gemini-5h", "displayName": "Five Hour Limit Remaining",
                         "window": "5h", "resetTime": "2026-10-17T03:20:00Z",
                         "remainingFraction": 1},
                    ],
                    "displayName": "Gemini Models",
                    "description": "Models within this group: Gemini 4 Neon",
                },
                {
                    "buckets": [
                        {"bucketId": "3p-weekly", "displayName": "Weekly Limit Remaining",
                         "window": "weekly", "remainingFraction": 1},
                        {"bucketId": "3p-5h", "displayName": "Five Hour Limit Remaining",
                         "window": "5h"},
                    ],
                    "displayName": "Claude and GPT models",
                    "description": "Models within this group: Claude Opus 5.5",
                },
            ],
            "description": "Within each group, models share a weekly limit and a 5-hour limit.",
        })
    }

    /// Answers like Google: the project, then `summary`.
    fn quota_http(project: Value, summary: Value) -> FakeHttp {
        FakeHttp::new(move |request| match request.url.as_str() {
            LOAD_CODE_ASSIST_URL => Ok(json!({
                "currentTier": {"id": "free-tier"},
                "cloudaicompanionProject": project,
            })),
            QUOTA_URL => Ok(summary.clone()),
            _ => Err(404),
        })
    }

    fn window(label: &str, used_percent: f64, resets_at: Option<i64>) -> Window {
        Window {
            label: label.to_owned(),
            used_percent,
            resets_at,
        }
    }

    #[test]
    fn usage_reads_each_limit_group_as_agy() {
        let http = quota_http(json!("aicode-consumers"), quota_summary());

        let usage = agy(Path::new("/unused"))
            .usage(&token_file(), &http)
            .unwrap();

        assert_eq!(
            usage,
            Some(Usage {
                windows: vec![
                    window("5h Gemini", 0.0, Some(NOW + 7200)),
                    window("7d Gemini", 75.0, Some(NOW + 283_200)),
                    window("5h Claude and GPT", 100.0, None),
                    window("7d Claude and GPT", 0.0, None),
                ]
            })
        );
        let requests = http.requests();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            assert_eq!(request.method, "POST");
            assert_eq!(request.header("Authorization"), Some("Bearer ya29.a"));
            assert_eq!(request.header("User-Agent"), Some("antigravity/cli/1.5.18"));
        }
        assert_eq!(
            requests[0].payload,
            Payload::Json(json!({"metadata": {"ideType": "ANTIGRAVITY"}}))
        );
        assert_eq!(
            (requests[1].url.as_str(), &requests[1].payload),
            (
                QUOTA_URL,
                &Payload::Json(json!({"project": "aicode-consumers"}))
            )
        );
    }

    #[test]
    fn usage_orders_5h_then_7d_then_other_windows() {
        let group = json!({"displayName": "Gemini", "buckets": [
            {"window": "daily", "remainingFraction": 1},
            {"window": "weekly", "remainingFraction": 1},
            {"window": "5h", "remainingFraction": 1},
            {"remainingFraction": 1},
        ]});

        let labels: Vec<String> = group_windows(&group)
            .into_iter()
            .map(|window| window.label)
            .collect();

        assert_eq!(labels, ["5h Gemini", "7d Gemini", "daily Gemini"]);
    }

    #[test]
    fn group_names_lose_a_trailing_models() {
        assert_eq!(short_group_name("Gemini Models"), "Gemini");
        assert_eq!(short_group_name("Claude and GPT models"), "Claude and GPT");
        assert_eq!(short_group_name("Gemini"), "Gemini");
        assert_eq!(short_group_name("Models"), "Models");
        assert_eq!(short_group_name("Über models"), "Über");
    }

    #[test]
    fn usage_without_groups_has_no_limits() {
        let http = quota_http(json!("aicode-consumers"), json!({"groups": []}));

        assert_eq!(
            agy(Path::new("/unused"))
                .usage(&token_file(), &http)
                .unwrap(),
            None
        );
    }

    #[test]
    fn usage_fails_on_an_unexpected_response() {
        let agy = agy(Path::new("/unused"));
        let no_project = quota_http(json!(null), quota_summary());
        let no_groups = quota_http(json!("aicode-consumers"), json!({"description": "?"}));

        let err = agy.usage(&token_file(), &no_project).unwrap_err();
        assert_eq!(
            err.to_string(),
            "unexpected response from daily-cloudcode-pa.googleapis.com"
        );
        assert_eq!(no_project.requests().len(), 1);
        let err = agy.usage(&token_file(), &no_groups).unwrap_err();
        assert_eq!(
            err.to_string(),
            "unexpected response from daily-cloudcode-pa.googleapis.com"
        );
    }

    #[test]
    fn usage_needs_the_agy_version_and_an_access_token() {
        fn missing_agy() -> Result<String> {
            bail!("could not run `agy --version`")
        }
        let without_agy = Agy::new(
            Path::new("/unused"),
            AgyConfig {
                version: missing_agy,
                ..config(true)
            },
        );
        let http = quota_http(json!("aicode-consumers"), quota_summary());

        let err = without_agy.usage(&token_file(), &http).unwrap_err();
        assert_eq!(err.to_string(), "could not run `agy --version`");
        let err = agy(Path::new("/unused"))
            .usage(&json!({"token": {}}), &http)
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            "no access token; log in to this account again"
        );
        assert!(http.requests().is_empty());
    }
}
