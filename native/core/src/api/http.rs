//! HTTP for the login and account calls: GET/POST/PUT/DELETE with headers, JSON or form bodies, and the status
//! plus body of an error reply (OAuth errors come as JSON). Port of src/core/http.ts. The `Http` trait lets the
//! auth and account modules be tested against fixtures without a network.

use std::io::Read;
use std::time::Duration;

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::Value;

/// Request timeout, as http.ts (10 s)
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// An HttpError's message when a request got no answer at all
pub const NO_ANSWER: &str = "network error";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
    Delete,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Delete => "DELETE",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    None,
    /// application/x-www-form-urlencoded
    Form(Vec<(String, String)>),
    /// application/json (already serialised)
    Json(String),
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Body,
}

/// Like http.ts's HttpError: `status` 0 = no answer at all (refused, no route, certificate, timeout)
#[derive(Debug, Clone, PartialEq)]
pub struct HttpError {
    pub status: u16,
    pub url: String,
    pub message: String,
    /// The response text of an error reply
    pub body: String,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.url, self.message)
    }
}

/// One HTTP exchange: the body text of a 2xx reply, else an HttpError. Implementations must be callable from
/// several threads.
pub trait Http: Send + Sync {
    fn send(&self, req: &Request) -> Result<String, HttpError>;
}

/// What `encodeURIComponent` leaves alone: A-Z a-z 0-9 - _ . ! ~ * ' ( )
const COMPONENT: &AsciiSet =
    &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'!').remove(b'~').remove(b'*').remove(b'\'').remove(b'(').remove(b')');

/// `encodeURIComponent`: everything but A-Z a-z 0-9 - _ . ! ~ * ' ( ) is percent-encoded (UTF-8)
pub fn url_encode(s: &str) -> String {
    utf8_percent_encode(s, COMPONENT).to_string()
}

pub fn form_encode(fields: &[(String, String)]) -> String {
    fields.iter().map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v))).collect::<Vec<_>>().join("&")
}

fn request(method: Method, url: &str, headers: &[(String, String)], body: Body) -> Request {
    Request { method, url: url.to_string(), headers: headers.to_vec(), body }
}

fn parse(text: &str, url: &str) -> Result<Value, HttpError> {
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    serde_json::from_str(text).map_err(|_| HttpError { status: 200, url: url.to_string(), message: "invalid JSON".into(), body: String::new() })
}

/// GET JSON. An empty body gives `Value::Null` (some APIs answer "nothing" that way)
pub fn get_json(http: &dyn Http, url: &str, headers: &[(String, String)]) -> Result<Value, HttpError> {
    parse(&http.send(&request(Method::Get, url, headers, Body::None))?, url)
}

/// POST a form, JSON back
pub fn post_form(http: &dyn Http, url: &str, fields: &[(&str, &str)]) -> Result<Value, HttpError> {
    let fields = fields.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let headers = [("Accept".to_string(), "application/json".to_string())];
    parse(&http.send(&request(Method::Post, url, &headers, Body::Form(fields)))?, url)
}

/// POST JSON, JSON back
pub fn post_json(http: &dyn Http, url: &str, body: &Value, headers: &[(String, String)]) -> Result<Value, HttpError> {
    let mut all = vec![("Accept".to_string(), "application/json".to_string())];
    all.extend(headers.iter().cloned());
    parse(&http.send(&request(Method::Post, url, &all, Body::Json(body.to_string())))?, url)
}

/// PUT or DELETE without a body; the reply body is ignored
pub fn send_request(http: &dyn Http, method: Method, url: &str, headers: &[(String, String)]) -> Result<(), HttpError> {
    http.send(&request(method, url, headers, Body::None)).map(|_| ())
}

/// The JSON body of an error reply, or None
pub fn error_body(e: &HttpError) -> Option<Value> {
    if e.body.is_empty() { None } else { serde_json::from_str(&e.body).ok() }
}

/// The real thing: ureq with rustls (the TV's OpenSSL is too old)
pub struct UreqHttp {
    agent: ureq::Agent,
}

impl UreqHttp {
    pub fn new() -> UreqHttp {
        let config = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(TIMEOUT))
            .http_status_as_error(false)
            .user_agent(crate::USER_AGENT)
            .build();
        UreqHttp { agent: config.into() }
    }

    fn call(&self, req: &Request) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        let (text, content_type) = match &req.body {
            Body::None => (String::new(), None),
            Body::Form(fields) => (form_encode(fields), Some("application/x-www-form-urlencoded")),
            Body::Json(s) => (s.clone(), Some("application/json")),
        };
        match req.method {
            Method::Get | Method::Delete => {
                let mut b = if req.method == Method::Get { self.agent.get(&req.url) } else { self.agent.delete(&req.url) };
                for (k, v) in &req.headers {
                    b = b.header(k.as_str(), v.as_str());
                }
                b.call()
            }
            Method::Post | Method::Put => {
                let mut b = if req.method == Method::Post { self.agent.post(&req.url) } else { self.agent.put(&req.url) };
                for (k, v) in &req.headers {
                    b = b.header(k.as_str(), v.as_str());
                }
                if let Some(ct) = content_type {
                    b = b.content_type(ct);
                }
                b.send(text.as_str())
            }
        }
    }
}

impl Default for UreqHttp {
    fn default() -> Self {
        Self::new()
    }
}

impl Http for UreqHttp {
    fn send(&self, req: &Request) -> Result<String, HttpError> {
        let fail = |status: u16, message: &str, body: String| HttpError { status, url: req.url.clone(), message: message.to_string(), body };
        let mut res = self.call(req).map_err(|e| match e {
            ureq::Error::Timeout(_) => fail(0, "timeout", String::new()),
            _ => fail(0, NO_ANSWER, String::new()),
        })?;
        let status = res.status().as_u16();
        let mut text = String::new();
        let read = res.body_mut().as_reader().take(8 * 1024 * 1024).read_to_string(&mut text);
        if (200..300).contains(&status) {
            read.map_err(|_| fail(0, NO_ANSWER, String::new()))?;
            Ok(text)
        } else {
            Err(fail(status, &format!("HTTP {status}"), text))
        }
    }
}

#[cfg(test)]
pub mod mock {
    //! A scripted Http for tests: replies are matched by method and URL prefix, in order of the script; every
    //! request is recorded.
    use super::*;
    use std::sync::Mutex;

    pub struct Reply {
        pub method: Method,
        pub prefix: String,
        pub result: Result<String, HttpError>,
        /// Used up after this many uses (None = unlimited)
        pub times: Option<usize>,
    }

    #[derive(Default)]
    pub struct MockHttp {
        pub replies: Mutex<Vec<Reply>>,
        pub log: Mutex<Vec<Request>>,
    }

    pub fn err(status: u16, body: &str) -> HttpError {
        HttpError { status, url: "mock".into(), message: format!("HTTP {status}"), body: body.to_string() }
    }

    impl MockHttp {
        pub fn new() -> MockHttp {
            MockHttp::default()
        }

        pub fn on(&self, method: Method, prefix: &str, result: Result<&str, HttpError>) -> &Self {
            self.script(method, prefix, result, None)
        }

        pub fn once(&self, method: Method, prefix: &str, result: Result<&str, HttpError>) -> &Self {
            self.script(method, prefix, result, Some(1))
        }

        fn script(&self, method: Method, prefix: &str, result: Result<&str, HttpError>, times: Option<usize>) -> &Self {
            self.replies.lock().unwrap().push(Reply { method, prefix: prefix.to_string(), result: result.map(|s| s.to_string()), times });
            self
        }

        pub fn requests(&self) -> Vec<Request> {
            self.log.lock().unwrap().clone()
        }

        pub fn count(&self, method: Method, prefix: &str) -> usize {
            self.requests().iter().filter(|r| r.method == method && r.url.starts_with(prefix)).count()
        }
    }

    impl Http for MockHttp {
        fn send(&self, req: &Request) -> Result<String, HttpError> {
            self.log.lock().unwrap().push(req.clone());
            let mut replies = self.replies.lock().unwrap();
            for i in 0..replies.len() {
                if replies[i].method == req.method && req.url.starts_with(&replies[i].prefix) {
                    let result = replies[i].result.clone();
                    if let Some(n) = replies[i].times.as_mut() {
                        *n -= 1;
                        if *n == 0 {
                            replies.remove(i);
                        }
                    }
                    return result.map_err(|mut e| {
                        e.url = req.url.clone();
                        e
                    });
                }
            }
            Err(HttpError { status: 0, url: req.url.clone(), message: NO_ANSWER.into(), body: String::new() })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_like_encode_uri_component() {
        assert_eq!(url_encode("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
        assert_eq!(url_encode("AZaz09-_.!~*'()"), "AZaz09-_.!~*'()");
        assert_eq!(url_encode("urn:ietf:params:oauth:grant-type:device_code"), "urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code");
        let f = vec![("client_id".to_string(), "x y".to_string()), ("scope".to_string(), "openid offline_access".to_string())];
        assert_eq!(form_encode(&f), "client_id=x%20y&scope=openid%20offline_access");
    }

    #[test]
    fn empty_body_is_null_and_garbage_is_an_error() {
        assert_eq!(parse("", "u").unwrap(), Value::Null);
        assert_eq!(parse("  \n", "u").unwrap(), Value::Null);
        assert_eq!(parse("{\"a\":1}", "u").unwrap()["a"], 1);
        let e = parse("<html>", "u").unwrap_err();
        assert_eq!((e.status, e.message.as_str()), (200, "invalid JSON"));
    }

    #[test]
    fn error_body_reads_json_only() {
        assert_eq!(error_body(&mock::err(400, "{\"error\":\"invalid_grant\"}")).unwrap()["error"], "invalid_grant");
        assert!(error_body(&mock::err(502, "<html>bad gateway</html>")).is_none());
        assert!(error_body(&mock::err(500, "")).is_none());
    }
}
