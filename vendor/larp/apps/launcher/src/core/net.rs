// SPDX-License-Identifier: GPL-3.0-or-later
//! HTTP access policy: HTTPS only, no credentials sent anywhere except an
//! optional GitHub token to api.github.com.

use super::download::CANCELLED;
use std::{
    io::Read,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ResponseHead {
    pub status: u16,
    pub content_length: Option<u64>,
    pub content_range: Option<String>,
}

pub(super) trait ResponseSink {
    fn head(&mut self, head: &ResponseHead) -> Result<(), String>;
    fn chunk(&mut self, bytes: &[u8]) -> Result<(), String>;
}

pub(super) const MAX_REDIRECTS: usize = 6;

pub(super) fn parse_decimal(raw: &str) -> Option<u64> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

pub(super) fn redirect_url(base: &str, location: &str) -> Result<String, String> {
    if location.starts_with('/') {
        let scheme_end = base
            .find("://")
            .map(|index| index + 3)
            .ok_or("The redirect base is not an absolute URL.")?;
        let host_end = base[scheme_end..]
            .find('/')
            .map_or(base.len(), |index| index + scheme_end);
        Ok(format!("{}{location}", &base[..host_end]))
    } else {
        Ok(location.to_owned())
    }
}

/// Whether the value of a variable switches something on, read as LARP reads its switches.
#[cfg(windows)]
fn switched_on(value: Option<&std::ffi::OsStr>) -> bool {
    value.and_then(|v| v.to_str()).is_some_and(|v| {
        let v = v.trim().trim_matches('"').trim();
        !["", "0", "off", "false", "no"].iter().any(|off| v.eq_ignore_ascii_case(off))
    })
}

/// A connection that ended in the middle of a download, for the player.
pub(super) fn interrupted(error: &dyn std::fmt::Display) -> String {
    format!("The download was interrupted ({error}). Start it again to continue where it stopped.")
}

#[derive(Clone)]
pub struct Net {
    agent: ureq::Agent,
    /// Tests serve fixtures from 127.0.0.1 over plain HTTP. Never set by the application.
    allow_loopback_http: bool,
    /// Large downloads go through WinHTTP on Windows, unless `LARP_DISABLE_WINHTTP` is on.
    #[cfg(windows)]
    use_winhttp: bool,
}

impl Default for Net {
    fn default() -> Self {
        Self::new(false)
    }
}

impl Net {
    pub fn new(allow_loopback_http: bool) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(60))
            .redirects(0)
            .user_agent(concat!("larpcity-launcher/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent,
            allow_loopback_http,
            #[cfg(windows)]
            use_winhttp: !switched_on(std::env::var_os("LARP_DISABLE_WINHTTP").as_deref()),
        }
    }

    /// Accepts `https://host/...`; plain HTTP only for loopback when tests allow it.
    pub fn check_url(&self, url: &str) -> Result<(), String> {
        if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err("The address contains spaces or control characters.".into());
        }
        if let Some(rest) = url.strip_prefix("https://") {
            if rest
                .split('/')
                .next()
                .is_some_and(|h| !h.is_empty() && !h.contains('@'))
            {
                return Ok(());
            }
            return Err(format!("Not a valid address: {url}"));
        }
        if self.allow_loopback_http {
            if let Some(rest) = url.strip_prefix("http://") {
                let host = rest.split('/').next().unwrap_or("");
                if host.starts_with("127.0.0.1:") || host == "127.0.0.1" {
                    return Ok(());
                }
            }
        }
        Err(format!("Only https:// addresses are used, not {url}"))
    }

    /// A GET with the policy applied to the address and to every redirect on the way.
    /// `headers` are extra request headers.
    pub fn get(&self, url: &str, headers: &[(&str, &str)]) -> Result<ureq::Response, String> {
        let mut url = url.to_owned();
        let mut retry_available = true;
        for _ in 0..MAX_REDIRECTS {
            self.check_url(&url)?;
            let resp = retry_interrupted_get(
                &mut retry_available,
                || {
                    let mut req = self.agent.get(&url);
                    for (k, v) in headers {
                        req = req.set(k, v);
                    }
                    if url.starts_with("https://api.github.com/") {
                        if let Some(token) = std::env::var("GITHUB_TOKEN")
                            .ok()
                            .filter(|t| !t.trim().is_empty())
                        {
                            req = req.set("Authorization", &format!("Bearer {}", token.trim()));
                        }
                    }
                    req.call()
                },
                std::thread::sleep,
            )
            .map_err(|e| describe(e, &url))?;
            if !matches!(resp.status(), 301 | 302 | 303 | 307 | 308) {
                return Ok(resp);
            }
            let location = resp
                .header("Location")
                .ok_or_else(|| format!("{} sent a redirect without a target.", host_of(&url)))?;
            url = redirect_url(&url, location)?;
        }
        Err(format!("Too many redirects from {}.", host_of(&url)))
    }

    /// Streams a response without buffering the archive in memory. Windows asks WinHTTP
    /// first; where that gets no answer, as with a proxy setting that is out of date, the
    /// way of the other systems is tried too, and what it says is what the player reads.
    pub(super) fn stream(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        sink: &mut dyn ResponseSink,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        self.check_url(url)?;
        #[cfg(windows)]
        if self.use_winhttp {
            let Err(error) = super::winhttp::stream(self, url, headers, sink, cancel) else {
                return Ok(());
            };
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.into());
            }
            if !error.is::<super::winhttp::CallFailed>() {
                return Err(format!("{error:#}"));
            }
        }
        self.stream_ureq(url, headers, sink, cancel)
    }

    fn stream_ureq(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        sink: &mut dyn ResponseSink,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let response = self.get(url, headers)?;
        let head = ResponseHead {
            status: response.status(),
            content_length: response.header("Content-Length").and_then(parse_decimal),
            content_range: response.header("Content-Range").map(str::to_owned),
        };
        sink.head(&head)?;
        let mut reader = response.into_reader();
        let mut buffer = vec![0u8; 1 << 16];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.into());
            }
            let count = reader
                .read(&mut buffer)
                .map_err(|error| interrupted(&error))?;
            if count == 0 {
                break;
            }
            sink.chunk(&buffer[..count])?;
        }
        Ok(())
    }

    /// A small text body (release lists, checksum files), capped at `limit` bytes.
    pub fn get_text(&self, url: &str, limit: u64) -> Result<String, String> {
        use std::io::Read;
        let mut body = String::new();
        self.get(url, &[("Accept", "application/json, text/plain, */*")])?
            .into_reader()
            .take(limit + 1)
            .read_to_string(&mut body)
            .map_err(|e| format!("Could not read the answer from {}: {e}", host_of(url)))?;
        if body.len() as u64 > limit {
            return Err(format!(
                "The answer from {} is larger than expected.",
                host_of(url)
            ));
        }
        Ok(body)
    }
}

// Only a broken connection before a GET has returned response headers is
// retried. The caller shares one budget across redirects; response bodies,
// HTTP status errors, TLS failures and ordinary timeouts are not retried.
fn retry_interrupted_get<T, E: std::error::Error + 'static>(
    available: &mut bool,
    mut send: impl FnMut() -> Result<T, E>,
    wait: impl FnOnce(Duration),
) -> Result<T, E> {
    let first = send();
    if let Err(error) = &first
        && *available
        && interrupted_connection(error)
    {
        *available = false;
        wait(Duration::from_millis(250));
        return send();
    }
    first
}

fn interrupted_connection(error: &(dyn std::error::Error + 'static)) -> bool {
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset};
    // Status errors are not transport failures, regardless of their response.
    if error
        .downcast_ref::<ureq::Error>()
        .is_some_and(|e| !matches!(e, ureq::Error::Transport(_)) || e.kind() != ureq::ErrorKind::Io)
    {
        return false;
    }
    let mut cause = Some(error);
    while let Some(error) = cause {
        if let Some(io) = error.downcast_ref::<std::io::Error>()
            && matches!(io.kind(), BrokenPipe | ConnectionAborted | ConnectionReset)
        {
            return true;
        }
        cause = error.source();
    }
    false
}

pub fn host_of(url: &str) -> &str {
    url.split("://")
        .nth(1)
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or(url)
}

fn describe(e: ureq::Error, url: &str) -> String {
    let host = host_of(url);
    match e {
        ureq::Error::Status(code, _) => refusal(code, host),
        ureq::Error::Transport(t) => format!("Could not reach {host}: {t}"),
    }
}

/// What a server says with a status of 400 and more, for the player.
pub(super) fn refusal(status: u16, host: &str) -> String {
    match status {
        451 => format!(
            "{host} has blocked this address (HTTP 451). Choose another release source in Settings."
        ),
        404 => format!("{host} has nothing at this address (HTTP 404)."),
        403 | 429 => format!("{host} is limiting requests. Try again in a few minutes."),
        code => format!("{host} answered HTTP {code}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pre_body_retry_is_narrow_and_consumes_one_budget() {
        use std::io::{Error, ErrorKind};
        for (kind, expected) in [
            (ErrorKind::BrokenPipe, 2),
            (ErrorKind::ConnectionAborted, 2),
            (ErrorKind::ConnectionReset, 2),
            (ErrorKind::TimedOut, 1),
            (ErrorKind::ConnectionRefused, 1),
            (ErrorKind::PermissionDenied, 1),
            (ErrorKind::InvalidData, 1),
            (ErrorKind::UnexpectedEof, 1),
        ] {
            let mut budget = true;
            let mut calls = 0;
            let mut waits = Vec::new();
            let result = retry_interrupted_get(
                &mut budget,
                || {
                    calls += 1;
                    Err::<(), _>(Error::from(kind))
                },
                |delay| waits.push(delay),
            );
            assert_eq!(result.unwrap_err().kind(), kind);
            assert_eq!(calls, expected, "{kind:?}");
            assert_eq!(waits, vec![Duration::from_millis(250); expected - 1]);
            assert_eq!(budget, expected == 1);
        }
    }

    #[test]
    fn response_and_redirect_hops_keep_the_same_retry_budget() {
        use std::io::{Error, ErrorKind};
        let mut budget = true;
        for status in [200, 302, 403, 503] {
            let response = retry_interrupted_get(
                &mut budget,
                || Ok::<_, Error>(status),
                |_| panic!("unexpected backoff"),
            );
            assert_eq!(response.unwrap(), status);
            assert!(budget);
        }
        let mut attempts = [Err(ErrorKind::ConnectionReset), Ok(42)].into_iter();
        assert_eq!(
            retry_interrupted_get(
                &mut budget,
                || attempts.next().unwrap().map_err(Error::from),
                |_| {},
            )
            .unwrap(),
            42
        );
        assert_eq!(attempts.len(), 0);
        let mut later = 0;
        assert!(
            retry_interrupted_get(
                &mut budget,
                || {
                    later += 1;
                    Err::<(), _>(Error::from(ErrorKind::BrokenPipe))
                },
                |_| panic!("retry budget was renewed"),
            )
            .is_err()
        );
        assert_eq!(later, 1);
    }

    #[test]
    fn retry_recognizes_nested_connection_errors_not_other_failures() {
        use std::io::{Error, ErrorKind};
        #[derive(Debug)]
        struct Wrapped(Box<dyn std::error::Error + 'static>);
        impl std::fmt::Display for Wrapped {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("wrapped transport error")
            }
        }
        impl std::error::Error for Wrapped {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(self.0.as_ref())
            }
        }
        for (kind, expected) in [
            (ErrorKind::ConnectionReset, true),
            (ErrorKind::TimedOut, false),
        ] {
            let nested = Wrapped(Box::new(Wrapped(Box::new(Error::from(kind)))));
            assert_eq!(interrupted_connection(&nested), expected);
        }
    }

    #[test]
    fn ureq_transport_errors_expose_the_io_cause_to_retry() {
        use std::io::{Error, ErrorKind};
        for (kind, expected) in [
            (ErrorKind::ConnectionReset, true),
            (ErrorKind::BrokenPipe, true),
            (ErrorKind::ConnectionAborted, true),
            (ErrorKind::TimedOut, false),
            (ErrorKind::PermissionDenied, false),
        ] {
            let error: ureq::Error = Error::from(kind).into();
            assert_eq!(interrupted_connection(&error), expected, "{kind:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_way_without_winhttp_is_a_switch() {
        for off in ["", "0", " 0 ", "off", "False", "NO", "\"0\""] {
            assert!(!switched_on(Some(off.as_ref())), "{off:?}");
        }
        for on in ["1", "on", "true", "yes", "2"] {
            assert!(switched_on(Some(on.as_ref())), "{on:?}");
        }
        assert!(!switched_on(None));
    }

    #[test]
    fn relative_redirect_resolution_keeps_the_current_origin() {
        assert_eq!(
            redirect_url("https://github.com/org/repo/releases", "/asset").unwrap(),
            "https://github.com/asset"
        );
        assert_eq!(
            redirect_url("https://github.com", "/asset").unwrap(),
            "https://github.com/asset"
        );
        assert_eq!(
            redirect_url("https://github.com/start", "https://cdn.example/asset").unwrap(),
            "https://cdn.example/asset"
        );
        assert!(redirect_url("not an absolute URL", "/asset").is_err());
        let downgrade =
            redirect_url("https://127.0.0.1:8123/start", "http://example.com/asset").unwrap();
        assert!(Net::new(true).check_url(&downgrade).is_err());
    }

    #[test]
    fn only_https_is_accepted() {
        let net = Net::new(false);
        assert!(
            net.check_url("https://git.larpcity.xyz/api/v1/repos/larpcity/larp/releases")
                .is_ok()
        );
        for bad in [
            "http://git.larpcity.xyz/x",
            "http://127.0.0.1:8000/x",
            "file:///C:/Windows/win.ini",
            "ftp://host/x",
            "https://",
            "https://user:pw@host/x",
            "https://host/a b",
            "https://host/a\nb",
            "javascript:alert(1)",
        ] {
            assert!(net.check_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn tests_may_use_loopback_http_only() {
        let net = Net::new(true);
        assert!(net.check_url("http://127.0.0.1:8123/releases").is_ok());
        assert!(net.check_url("http://127.0.0.1.evil.example/x").is_err());
        assert!(net.check_url("http://localhost.evil.example/x").is_err());
        assert!(net.check_url("http://192.168.0.5/x").is_err());
    }
}
