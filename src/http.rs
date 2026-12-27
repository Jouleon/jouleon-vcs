//! Smart HTTP client (protocol v0/v1, `Documentation/gitprotocol-http.txt` of Git) for fetch
//! and push over https: `GET <url>/info/refs?service=...` for the advertisement and
//! `POST <url>/git-upload-pack` / `git-receive-pack` for the exchange.
//!
//! Blocking, through `ureq` with rustls (ring) and the operating system's root certificates
//! (on Android the system certificate folders), like the cloud backend of `jouleon-llm`.
//! Honours `HTTPS_PROXY` / `HTTP_PROXY` / `NO_PROXY`. Credentials go as HTTP basic
//! authentication and never into URLs, logs or error messages.

use crate::pack::MAX_PACK;
use crate::protocol::{self, Advertisement};
use crate::{Credentials, VcsError};
use std::sync::Arc;
use std::time::Duration;

/// Largest reference advertisement or push report read into memory (16 MiB, some 200 000
/// references).
const MAX_REPLY: u64 = 16 << 20;

/// Most of an error page that is read (64 KiB); the message shows the first 200 characters.
const MAX_ERROR_PAGE: u64 = 64 << 10;

/// Git services.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Service {
    UploadPack,
    ReceivePack,
}

impl Service {
    fn name(self) -> &'static str {
        match self {
            Service::UploadPack => "git-upload-pack",
            Service::ReceivePack => "git-receive-pack",
        }
    }
}

/// A smart HTTP remote.
pub(crate) struct HttpRemote {
    agent: ureq::Agent,
    url: String,
    auth: Option<String>,
}

impl HttpRemote {
    /// A client for `url` (`https://…`; plain `http://` too, without credentials).
    /// User info in the URL (`https://user:token@host/…`) is used as credentials when
    /// `credentials` is `None`, and removed from the URL.
    ///
    /// # Errors
    ///
    /// [`VcsError::Invalid`] for another scheme, and for credentials with a plain `http://` URL
    /// unless the host is this computer (`localhost`, `127.0.0.1`, `[::1]`): anyone on the way
    /// could read them. Same rule as the cloud backend of `jouleon-llm`.
    pub fn new(url: &str, credentials: Option<&Credentials>) -> Result<Self, VcsError> {
        let (clean, from_url) = split_userinfo(url);
        let creds = credentials.cloned().or(from_url);
        let agent = agent(&clean)?;
        if creds.is_some() && !keeps_secrets(&clean) {
            return Err(VcsError::Invalid(format!(
                "{clean} is not encrypted, so the credentials are not sent; use an https:// \
                 address"
            )));
        }
        let auth = creds.map(|c| {
            use std::fmt::Write;
            let raw = format!("{}:{}", c.username, c.token);
            let mut s = String::from("Basic ");
            let _ = write!(s, "{}", base64(raw.as_bytes()));
            s
        });
        Ok(HttpRemote {
            agent,
            url: clean.trim_end_matches('/').to_string(),
            auth,
        })
    }

    /// The reference advertisement of `service`.
    pub fn advertise(&self, service: Service) -> Result<Advertisement, VcsError> {
        let url = format!("{}/info/refs?service={}", self.url, service.name());
        let mut req = self.agent.get(&url);
        if let Some(a) = &self.auth {
            req = req.header("Authorization", a);
        }
        let resp = req.call().map_err(|e| self.network(e))?;
        let (ctype, body) = self.read(resp)?;
        let want = format!("application/x-{}-advertisement", service.name());
        if !ctype.starts_with(&want) {
            return Err(VcsError::Protocol(format!(
                "{} is not a smart Git HTTP server (content type {ctype:?})",
                self.url
            )));
        }
        protocol::parse_advertisement(&body, true)
    }

    /// Fetch: posts the request `body` and hands the pack of the answer to `import` while it
    /// arrives.
    pub fn fetch(
        &self,
        body: &[u8],
        import: impl FnOnce(&mut dyn std::io::Read) -> Result<(), VcsError>,
    ) -> Result<(), VcsError> {
        let resp = self.check(self.post(Service::UploadPack, body)?)?;
        let body = resp.into_body().into_with_config().limit(MAX_PACK).reader();
        let mut pack = protocol::PackReader::new(body);
        let done = import(&mut pack);
        match pack.error {
            Some(e) => Err(match e {
                VcsError::Io(e) => self.read_error(ureq::Error::from(e), MAX_PACK),
                e => e,
            }),
            None => done,
        }
    }

    /// Push: posts `body` and returns the report.
    pub fn push(&self, body: &[u8]) -> Result<Vec<u8>, VcsError> {
        let resp = self.post(Service::ReceivePack, body)?;
        Ok(self.read(resp)?.1)
    }

    fn post(
        &self,
        service: Service,
        body: &[u8],
    ) -> Result<ureq::http::Response<ureq::Body>, VcsError> {
        let url = format!("{}/{}", self.url, service.name());
        let mut req = self
            .agent
            .post(&url)
            .header(
                "Content-Type",
                format!("application/x-{}-request", service.name()),
            )
            .header("Accept", format!("application/x-{}-result", service.name()));
        if let Some(a) = &self.auth {
            req = req.header("Authorization", a);
        }
        req.send(body).map_err(|e| self.network(e))
    }

    /// `resp` if its status says success, else the error it stands for.
    fn check(
        &self,
        mut resp: ureq::http::Response<ureq::Body>,
    ) -> Result<ureq::http::Response<ureq::Body>, VcsError> {
        let status = resp.status().as_u16();
        if status == 401 || status == 403 {
            return Err(VcsError::AuthRequired {
                url: self.url.clone(),
            });
        }
        if !(200..300).contains(&status) {
            use std::io::Read;
            let mut body = Vec::new();
            let _ = resp
                .body_mut()
                .as_reader()
                .take(MAX_ERROR_PAGE)
                .read_to_end(&mut body);
            let text = String::from_utf8_lossy(&body);
            let text: String = text.chars().take(200).collect();
            return Err(VcsError::Network(format!(
                "{} answered HTTP {status}: {}",
                self.url,
                text.trim()
            )));
        }
        Ok(resp)
    }

    /// Content type and body of `resp`, at most [`MAX_REPLY`] bytes.
    fn read(&self, resp: ureq::http::Response<ureq::Body>) -> Result<(String, Vec<u8>), VcsError> {
        let mut resp = self.check(resp)?;
        let ctype = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let body = resp
            .body_mut()
            .with_config()
            .limit(MAX_REPLY)
            .read_to_vec()
            .map_err(|e| self.read_error(e, MAX_REPLY))?;
        Ok((ctype, body))
    }

    fn read_error(&self, e: ureq::Error, limit: u64) -> VcsError {
        match e {
            ureq::Error::BodyExceedsLimit(_) => VcsError::Network(format!(
                "{}: the answer is larger than {} MiB, the most a workspace may have",
                self.url,
                limit >> 20
            )),
            e => self.network(e),
        }
    }

    fn network(&self, e: ureq::Error) -> VcsError {
        VcsError::Network(format!("{}: {e}", self.url))
    }
}

/// The HTTP client for requests to `url`: timeouts, proxy from the environment, Git user agent
/// and, for `https://`, rustls with the system's root certificates.
pub(crate) fn agent(url: &str) -> Result<ureq::Agent, VcsError> {
    let timeout = Some(Duration::from_secs(60));
    let mut config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(timeout)
        .timeout_per_read(timeout)
        .proxy(proxy_for(url, ureq::Proxy::try_from_env()))
        // GitHub serves the smart protocol only to user agents that start with "git/".
        .user_agent(concat!(
            "git/2.0 (jouleon-vcs ",
            env!("CARGO_PKG_VERSION"),
            ")"
        ));
    if url.starts_with("https://") {
        config = config.tls_config(tls_config());
    } else if !url.starts_with("http://") {
        return Err(VcsError::Invalid(format!("not an http(s) URL: {url}")));
    }
    Ok(config.build().new_agent())
}

/// The proxy for `url`: requests to this computer stay on it.
fn proxy_for(url: &str, from_env: Option<ureq::Proxy>) -> Option<ureq::Proxy> {
    from_env.filter(|_| !is_loopback(url))
}

/// Whether nobody on the way can read what goes to `url` (without user info): https, or this
/// computer.
pub(crate) fn keeps_secrets(url: &str) -> bool {
    url.starts_with("https://") || is_loopback(url)
}

/// Whether `url` (without user info) names this computer.
fn is_loopback(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    ["127.0.0.1", "localhost", "[::1]"].iter().any(|host| {
        authority
            .strip_prefix(host)
            .is_some_and(|port| port.is_empty() || port.starts_with(':'))
    })
}

/// `url` without `user:password@`, and those credentials if present.
pub(crate) fn split_userinfo(url: &str) -> (String, Option<Credentials>) {
    let Some((scheme, rest)) = url.split_once("://") else {
        return (url.to_string(), None);
    };
    let host_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..host_end];
    match authority.rsplit_once('@') {
        Some((userinfo, host)) => {
            let (user, pass) = userinfo.split_once(':').unwrap_or((userinfo, ""));
            let creds = Credentials {
                username: percent_decode(user),
                token: percent_decode(pass),
            };
            (
                format!("{scheme}://{host}{}", &rest[host_end..]),
                Some(creds),
            )
        }
        None => (url.to_string(), None),
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(T[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Root certificates of the operating system.
#[cfg(not(target_os = "android"))]
fn native_roots() -> Vec<rustls::pki_types::CertificateDer<'static>> {
    rustls_native_certs::load_native_certs().certs
}

/// Root certificates of Android: the system store and, from Android 14, the updatable Conscrypt
/// APEX store (Android has no OpenSSL bundle file).
#[cfg(target_os = "android")]
fn native_roots() -> Vec<rustls::pki_types::CertificateDer<'static>> {
    use std::path::Path;
    let mut certs = Vec::new();
    for dir in [
        "/apex/com.android.conscrypt/cacerts",
        "/system/etc/security/cacerts",
    ] {
        let dir = Path::new(dir);
        if dir.is_dir() {
            certs.extend(rustls_native_certs::load_certs_from_paths(None, Some(dir)).certs);
        }
    }
    certs.sort_unstable_by(|a, b| a.as_ref().cmp(b.as_ref()));
    certs.dedup();
    certs
}

// rustls 0.23.48 deprecated the ring provider (no post-quantum key exchange); the alternative
// aws-lc-rs needs CMake and a C toolchain for Android. Same choice as jouleon-llm's cloud backend.
#[allow(deprecated)]
fn tls_config() -> ureq::tls::TlsConfig {
    let roots: Vec<ureq::tls::Certificate<'static>> = native_roots()
        .iter()
        .map(|c| ureq::tls::Certificate::from_der(c.as_ref()).to_owned())
        .collect();
    ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::from(roots))
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        for (i, o) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(i.as_bytes()), o);
        }
    }

    #[test]
    fn credentials_go_over_plain_http_only_to_this_computer() {
        let creds = Credentials {
            username: "bob".into(),
            token: "s3cret".into(),
        };
        for ok in [
            "https://example.com/x.git",
            "http://localhost/x.git",
            "http://localhost:3000/x.git",
            "http://127.0.0.1:3000/x.git",
            "http://[::1]:3000/x.git",
        ] {
            assert!(HttpRemote::new(ok, Some(&creds)).is_ok(), "{ok}");
        }
        for bad in [
            "http://example.com/x.git",
            "http://192.168.1.5:3000/x.git",
            "http://localhost.example.com/x.git",
            "http://127.0.0.1.example.com/x.git",
            "http://localhost:3000@example.com/x.git",
            "http://example.com?localhost",
        ] {
            let e = HttpRemote::new(bad, Some(&creds))
                .err()
                .unwrap()
                .to_string();
            assert!(e.contains("not encrypted") && !e.contains("s3cret"), "{e}");
        }
        // Credentials in the URL follow the same rule; without credentials plain http works.
        let e = HttpRemote::new("http://bob:s3cret@example.com/x.git", None)
            .err()
            .unwrap()
            .to_string();
        assert!(e.contains("not encrypted") && !e.contains("s3cret"), "{e}");
        assert!(HttpRemote::new("http://example.com/x.git", None).is_ok());
    }

    #[test]
    fn requests_to_this_computer_use_no_proxy() {
        let proxy = || Some(ureq::Proxy::new("http://proxy.example:3128").unwrap());
        assert!(proxy_for("http://localhost:3000/x.git", proxy()).is_none());
        assert!(proxy_for("http://example.com/x.git", proxy()).is_some());
        assert!(proxy_for("https://example.com/x.git", proxy()).is_some());
    }

    #[test]
    fn credentials_are_taken_out_of_the_url() {
        let (url, c) = split_userinfo("https://bob:s%40cret@example.com/x/y.git");
        assert_eq!(url, "https://example.com/x/y.git");
        let c = c.unwrap();
        assert_eq!((c.username.as_str(), c.token.as_str()), ("bob", "s@cret"));
        let (url, c) = split_userinfo("https://example.com/a@b");
        assert_eq!(url, "https://example.com/a@b");
        assert!(c.is_none());
    }
}
