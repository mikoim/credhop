//! HTTPS requests for `credhop usage`, behind a trait so tests can fake them.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Result, anyhow};
use serde_json::Value;

use crate::time::parse_http_date;

/// The requests the providers make. Each parses the JSON response and turns a
/// non-2xx status into a [`StatusError`].
pub trait Http: Sync {
    /// GETs `url` with extra `headers`.
    fn get_json(&self, url: &str, headers: &[(&str, &str)]) -> Result<Value>;
    /// POSTs `body` as JSON with extra `headers`.
    fn post_json(&self, url: &str, headers: &[(&str, &str)], body: &Value) -> Result<Value>;
    /// POSTs `form` as `application/x-www-form-urlencoded`.
    fn post_form(&self, url: &str, form: &[(&str, &str)]) -> Result<Value>;
}

/// A non-2xx response. The body is never kept: it may hold credentials.
#[derive(Debug)]
pub struct StatusError {
    pub status: u16,
    pub host: String,
    /// The seconds a `Retry-After` header asked to wait.
    #[allow(dead_code, reason = "read by a later consumer, not by the CLI itself")]
    pub retry_after: Option<u64>,
}

impl fmt::Display for StatusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HTTP {} from {}", self.status, self.host)
    }
}

impl std::error::Error for StatusError {}

/// The host of `url` for messages: `https://api.anthropic.com/api/x` → `api.anthropic.com`.
pub fn host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?']).next().unwrap_or(rest)
}

/// The seconds a `Retry-After` value asks to wait: a number of seconds, or
/// the time from `now` to an HTTP date (0 once it is past). None when malformed.
pub fn parse_retry_after(value: &str, now: i64) -> Option<u64> {
    let value = value.trim();
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        return value.parse().ok();
    }
    let at = parse_http_date(value)?;
    Some(u64::try_from(at.saturating_sub(now)).unwrap_or(0))
}

/// [`Http`] over HTTPS with ureq.
pub struct Ureq {
    agent: ureq::Agent,
}

impl Default for Ureq {
    fn default() -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .https_only(true)
            // Error statuses come back as responses, so that `Retry-After` can be read.
            .http_status_as_error(false)
            .user_agent(concat!("credhop/", env!("CARGO_PKG_VERSION")))
            .build()
            .new_agent();
        Self { agent }
    }
}

impl Http for Ureq {
    fn get_json(&self, url: &str, headers: &[(&str, &str)]) -> Result<Value> {
        let mut request = self.agent.get(url);
        for &(name, value) in headers {
            request = request.header(name, value);
        }
        read_json(url, request.call())
    }

    fn post_json(&self, url: &str, headers: &[(&str, &str)], body: &Value) -> Result<Value> {
        let body = body.to_string();
        let mut request = self
            .agent
            .post(url)
            .header("Content-Type", "application/json");
        for &(name, value) in headers {
            request = request.header(name, value);
        }
        read_json(url, request.send(body.as_str()))
    }

    fn post_form(&self, url: &str, form: &[(&str, &str)]) -> Result<Value> {
        read_json(url, self.agent.post(url).send_form(form.iter().copied()))
    }
}

/// Parses a ureq response as JSON, naming only the host in errors.
fn read_json(
    url: &str,
    response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<Value> {
    let host = host(url);
    let response = response.map_err(|e| anyhow!("request to {host} failed: {e}"))?;
    read_response(host, response, unix_now())
}

/// Parses `response` as JSON, or turns a non-2xx status into a [`StatusError`].
fn read_response(
    host: &str,
    mut response: ureq::http::Response<ureq::Body>,
    now: i64,
) -> Result<Value> {
    let status = response.status();
    if !status.is_success() {
        let retry_after = response
            .headers()
            .get("Retry-After")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| parse_retry_after(value, now));
        return Err(StatusError {
            status: status.as_u16(),
            host: host.to_owned(),
            retry_after,
        }
        .into());
    }
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| anyhow!("request to {host} failed: {e}"))?;
    serde_json::from_str(&body).map_err(|_| anyhow!("unexpected response from {host}"))
}

/// The current time in Unix seconds, for `Retry-After` dates.
fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

/// An [`Http`] for tests: canned answers and a record of the requests.
#[cfg(test)]
pub mod fake {
    use std::sync::Mutex;

    use serde_json::Value;

    use super::{Http, StatusError, host};

    /// What a request carried besides its headers.
    #[derive(Debug, Clone, PartialEq)]
    pub enum Payload {
        None,
        Json(Value),
        Form(Vec<(String, String)>),
    }

    /// A request [`FakeHttp`] received.
    #[derive(Debug, Clone, PartialEq)]
    pub struct Request {
        pub method: &'static str,
        pub url: String,
        pub headers: Vec<(String, String)>,
        pub payload: Payload,
    }

    impl Request {
        pub fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, value)| value.as_str())
        }
    }

    type Respond = dyn Fn(&Request) -> Result<Value, u16> + Send + Sync;

    /// Answers each request with `respond`, a JSON body or an error status, and records it.
    pub struct FakeHttp {
        respond: Box<Respond>,
        requests: Mutex<Vec<Request>>,
        retry_after: Option<u64>,
    }

    impl FakeHttp {
        pub fn new(
            respond: impl Fn(&Request) -> Result<Value, u16> + Send + Sync + 'static,
        ) -> Self {
            Self {
                respond: Box::new(respond),
                requests: Mutex::new(Vec::new()),
                retry_after: None,
            }
        }

        /// Makes every error status carry `Retry-After: <seconds>`.
        pub fn with_retry_after(mut self, seconds: u64) -> Self {
            self.retry_after = Some(seconds);
            self
        }

        /// The requests received so far, in order.
        pub fn requests(&self) -> Vec<Request> {
            self.requests.lock().unwrap().clone()
        }

        fn answer(
            &self,
            method: &'static str,
            url: &str,
            headers: &[(&str, &str)],
            payload: Payload,
        ) -> anyhow::Result<Value> {
            let request = Request {
                method,
                url: url.to_owned(),
                headers: headers
                    .iter()
                    .map(|&(name, value)| (name.to_owned(), value.to_owned()))
                    .collect(),
                payload,
            };
            let response = (self.respond)(&request);
            self.requests.lock().unwrap().push(request);
            response.map_err(|status| {
                StatusError {
                    status,
                    host: host(url).to_owned(),
                    retry_after: self.retry_after,
                }
                .into()
            })
        }
    }

    impl Http for FakeHttp {
        fn get_json(&self, url: &str, headers: &[(&str, &str)]) -> anyhow::Result<Value> {
            self.answer("GET", url, headers, Payload::None)
        }

        fn post_json(
            &self,
            url: &str,
            headers: &[(&str, &str)],
            body: &Value,
        ) -> anyhow::Result<Value> {
            self.answer("POST", url, headers, Payload::Json(body.clone()))
        }

        fn post_form(&self, url: &str, form: &[(&str, &str)]) -> anyhow::Result<Value> {
            let form = form
                .iter()
                .map(|&(key, value)| (key.to_owned(), value.to_owned()))
                .collect();
            self.answer("POST", url, &[], Payload::Form(form))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{FakeHttp, Payload};
    use super::*;
    use serde_json::json;

    #[test]
    fn host_strips_the_scheme_and_the_path() {
        assert_eq!(
            host("https://api.anthropic.com/api/oauth/usage"),
            "api.anthropic.com"
        );
        assert_eq!(host("https://chatgpt.com?x=1"), "chatgpt.com");
        assert_eq!(host("chatgpt.com"), "chatgpt.com");
    }

    #[test]
    fn status_error_names_only_the_status_and_the_host() {
        let error = StatusError {
            status: 401,
            host: "chatgpt.com".to_owned(),
            retry_after: None,
        };
        assert_eq!(error.to_string(), "HTTP 401 from chatgpt.com");
    }

    fn response(
        status: u16,
        headers: &[(&str, &str)],
        body: &str,
    ) -> ureq::http::Response<ureq::Body> {
        let mut builder = ureq::http::Response::builder().status(status);
        for &(name, value) in headers {
            builder = builder.header(name, value);
        }
        builder
            .body(ureq::Body::builder().data(body.to_owned()))
            .unwrap()
    }

    #[test]
    fn error_statuses_carry_retry_after() {
        let err = read_response(
            "api.anthropic.com",
            response(429, &[("Retry-After", "120")], "{}"),
            0,
        )
        .unwrap_err();
        let status = err.downcast_ref::<StatusError>().unwrap();
        assert_eq!(
            (status.status, status.host.as_str(), status.retry_after),
            (429, "api.anthropic.com", Some(120))
        );
        assert_eq!(err.to_string(), "HTTP 429 from api.anthropic.com");

        let err = read_response("chatgpt.com", response(401, &[], "{}"), 0).unwrap_err();
        assert_eq!(err.downcast_ref::<StatusError>().unwrap().retry_after, None);
    }

    #[test]
    fn success_responses_are_parsed_as_json() {
        let ok = read_response("a.example", response(200, &[], r#"{"ok":true}"#), 0);
        assert_eq!(ok.unwrap(), json!({"ok": true}));
        let err = read_response("a.example", response(200, &[], "not json"), 0).unwrap_err();
        assert_eq!(err.to_string(), "unexpected response from a.example");
    }

    #[test]
    fn retry_after_takes_seconds_or_an_http_date() {
        let date = "Sun, 06 Nov 1994 08:49:37 GMT"; // 784111777
        assert_eq!(parse_retry_after("120", 0), Some(120));
        assert_eq!(parse_retry_after(" 0 ", 0), Some(0));
        assert_eq!(parse_retry_after(date, 784_111_777 - 90), Some(90));
        assert_eq!(parse_retry_after(date, 784_111_777 + 5), Some(0));
        for value in [
            "",
            "-5",
            "1.5",
            "soon",
            "99999999999999999999999",
            "Sunday, 06-Nov-94 08:49:37 GMT",
        ] {
            assert_eq!(parse_retry_after(value, 0), None, "{value}");
        }
    }

    #[test]
    fn fake_http_can_ask_to_retry_after() {
        let http = FakeHttp::new(|_| Err(429)).with_retry_after(600);
        let err = http.get_json("https://a.example/x", &[]).unwrap_err();
        assert_eq!(
            err.downcast_ref::<StatusError>().unwrap().retry_after,
            Some(600)
        );
    }

    #[test]
    fn ureq_transport_errors_name_only_the_host() {
        let err = Ureq::default()
            .get_json("http://127.0.0.1:9/usage", &[])
            .unwrap_err();
        assert!(
            err.to_string()
                .starts_with("request to 127.0.0.1:9 failed: "),
            "{err}"
        );
    }

    #[test]
    fn fake_http_answers_and_records_requests() {
        let http = FakeHttp::new(|request| match request.method {
            "GET" => Ok(json!({"ok": true})),
            _ => Err(400),
        });

        let body = http
            .get_json("https://a.example/x", &[("Authorization", "Bearer t")])
            .unwrap();
        let err = http
            .post_form("https://b.example/y", &[("k", "v")])
            .unwrap_err();

        assert_eq!(body, json!({"ok": true}));
        let status = err.downcast_ref::<StatusError>().unwrap();
        assert_eq!((status.status, status.host.as_str()), (400, "b.example"));
        let requests = http.requests();
        assert_eq!(requests[0].header("Authorization"), Some("Bearer t"));
        assert_eq!(
            requests[1].payload,
            Payload::Form(vec![("k".to_owned(), "v".to_owned())])
        );
    }

    #[test]
    fn fake_http_records_the_headers_of_json_posts() {
        let http = FakeHttp::new(|_| Ok(json!({})));

        http.post_json(
            "https://c.example/z",
            &[("User-Agent", "agent/1")],
            &json!({"a": 1}),
        )
        .unwrap();

        let request = &http.requests()[0];
        assert_eq!(request.header("User-Agent"), Some("agent/1"));
        assert_eq!(request.payload, Payload::Json(json!({"a": 1})));
    }
}
