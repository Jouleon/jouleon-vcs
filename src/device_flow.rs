//! Sign-in with the OAuth 2.0 device authorization grant (RFC 8628) as GitHub offers it for
//! OAuth apps ("device flow", Git support G4, jouleon/jouleon#355): the app shows a short user
//! code, the user enters it at `https://github.com/login/device` in any browser, and the app
//! polls until GitHub hands out a token. No password and no client secret pass through the
//! app; the OAuth app needs only its public client id.
//!
//! Blocking HTTP through the same client as [`crate::http`]. The caller waits `interval`
//! seconds between [`poll`] calls (and longer after [`DevicePoll::SlowDown`]) and stores the
//! token in the operating system's key store, never in the workspace.

use crate::{Credentials, VcsError};
use serde::Deserialize;

/// GitHub's web host, for [`start`] and [`poll`].
pub const GITHUB: &str = "https://github.com";

/// User name sent with a device-flow token over HTTPS. GitHub ignores the user name when the
/// password is a token; this is the name its own tools use.
pub const TOKEN_USERNAME: &str = "x-access-token";

/// A started device sign-in.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DeviceCode {
    /// Secret code of this sign-in, passed back to [`poll`]; not shown to the user.
    pub device_code: String,
    /// Code the user types on the verification page, e.g. `WDJB-MJHT`.
    pub user_code: String,
    /// Page where the user enters [`Self::user_code`].
    pub verification_uri: String,
    /// Lifetime of the codes in s.
    pub expires_in: u64,
    /// Smallest wait between two polls in s.
    #[serde(default = "default_interval")]
    pub interval: u64,
}

fn default_interval() -> u64 {
    5
}

/// Answer of one [`poll`].
#[derive(Clone, PartialEq, Eq)]
pub enum DevicePoll {
    /// The user has not entered the code yet; poll again after the interval.
    Pending,
    /// Polled too fast; wait this many s before the next poll.
    SlowDown {
        /// New interval in s.
        interval: u64,
    },
    /// Signed in: credentials for HTTPS remotes of the host.
    Token(Credentials),
    /// The user declined the sign-in.
    Denied,
    /// The codes expired; start again.
    Expired,
}

impl std::fmt::Debug for DevicePoll {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DevicePoll::Pending => write!(f, "Pending"),
            DevicePoll::SlowDown { interval } => write!(f, "SlowDown({interval} s)"),
            // Credentials' Debug redacts the token.
            DevicePoll::Token(c) => write!(f, "Token({c:?})"),
            DevicePoll::Denied => write!(f, "Denied"),
            DevicePoll::Expired => write!(f, "Expired"),
        }
    }
}

/// Starts a device sign-in at `host` (normally [`GITHUB`]) for the OAuth app `client_id` with
/// the space-separated `scope` (`repo` for private repositories, `public_repo` otherwise).
pub fn start(host: &str, client_id: &str, scope: &str) -> Result<DeviceCode, VcsError> {
    if client_id.trim().is_empty() {
        return Err(VcsError::Invalid("no OAuth client id".into()));
    }
    let url = format!("{}/login/device/code", host.trim_end_matches('/'));
    let body = post_form(&url, &[("client_id", client_id), ("scope", scope)])?;
    parse_code(&body)
}

/// Asks `host` once whether the sign-in `device_code` is done.
pub fn poll(host: &str, client_id: &str, device_code: &str) -> Result<DevicePoll, VcsError> {
    let url = format!("{}/login/oauth/access_token", host.trim_end_matches('/'));
    let body = post_form(
        &url,
        &[
            ("client_id", client_id),
            ("device_code", device_code),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ],
    )?;
    parse_poll(&body)
}

fn post_form(url: &str, form: &[(&str, &str)]) -> Result<String, VcsError> {
    if !crate::http::keeps_secrets(url) {
        return Err(VcsError::Invalid(format!(
            "{url} is not encrypted, so it cannot be used to sign in; use an https:// address"
        )));
    }
    let agent = crate::http::agent(url)?;
    let mut resp = agent
        .post(url)
        .header("Accept", "application/json")
        .send_form(form.iter().copied())
        .map_err(|e| VcsError::Network(format!("{url}: {e}")))?;
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .with_config()
        .limit(1 << 20)
        .read_to_string()
        .map_err(|e| VcsError::Network(format!("{url}: {e}")))?;
    // RFC 8628 errors come as HTTP 400 with a JSON body; GitHub answers 200 for them.
    if !(200..300).contains(&status) && status != 400 {
        let short: String = text.chars().take(200).collect();
        return Err(VcsError::Network(format!(
            "{url} answered HTTP {status}: {}",
            short.trim()
        )));
    }
    Ok(text)
}

#[derive(Deserialize)]
struct ErrorBody {
    error: String,
    #[serde(default)]
    error_description: Option<String>,
    #[serde(default)]
    interval: Option<u64>,
}

fn parse_code(body: &str) -> Result<DeviceCode, VcsError> {
    if let Ok(e) = serde_json::from_str::<ErrorBody>(body) {
        return Err(VcsError::Protocol(format!(
            "device sign-in refused: {}{}",
            e.error,
            e.error_description
                .map(|d| format!(" ({d})"))
                .unwrap_or_default()
        )));
    }
    serde_json::from_str(body)
        .map_err(|e| VcsError::Protocol(format!("unexpected device code answer: {e}")))
}

fn parse_poll(body: &str) -> Result<DevicePoll, VcsError> {
    #[derive(Deserialize)]
    struct TokenBody {
        access_token: String,
    }
    if let Ok(t) = serde_json::from_str::<TokenBody>(body) {
        return Ok(DevicePoll::Token(Credentials {
            username: TOKEN_USERNAME.into(),
            token: t.access_token,
        }));
    }
    let e: ErrorBody = serde_json::from_str(body)
        .map_err(|_| VcsError::Protocol("unexpected token answer".into()))?;
    Ok(match e.error.as_str() {
        "authorization_pending" => DevicePoll::Pending,
        "slow_down" => DevicePoll::SlowDown {
            interval: e.interval.unwrap_or(10),
        },
        "access_denied" => DevicePoll::Denied,
        "expired_token" => DevicePoll::Expired,
        other => {
            return Err(VcsError::Protocol(format!(
                "device sign-in failed: {other}{}",
                e.error_description
                    .map(|d| format!(" ({d})"))
                    .unwrap_or_default()
            )))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_in_over_an_encrypted_connection_only() {
        let e = post_form("http://example.com/login/device/code", &[]).unwrap_err();
        assert!(e.to_string().contains("not encrypted"), "{e}");
    }

    // Answers as documented in GitHub's "Authorizing OAuth apps" (device flow) and RFC 8628 §3.
    #[test]
    fn parses_device_code() {
        let c = parse_code(
            r#"{"device_code":"3584d83530557fdd1f46af8289938c8ef79f9dc5","user_code":"WDJB-MJHT",
            "verification_uri":"https://github.com/login/device","expires_in":900,"interval":5}"#,
        )
        .unwrap();
        assert_eq!(c.user_code, "WDJB-MJHT");
        assert_eq!(c.verification_uri, "https://github.com/login/device");
        assert_eq!((c.expires_in, c.interval), (900, 5));
        let e = parse_code(r#"{"error":"device_flow_disabled"}"#).unwrap_err();
        assert!(e.to_string().contains("device_flow_disabled"));
    }

    #[test]
    fn parses_poll_answers() {
        assert_eq!(
            parse_poll(r#"{"error":"authorization_pending"}"#).unwrap(),
            DevicePoll::Pending
        );
        assert_eq!(
            parse_poll(r#"{"error":"slow_down","interval":10}"#).unwrap(),
            DevicePoll::SlowDown { interval: 10 }
        );
        assert_eq!(
            parse_poll(r#"{"error":"access_denied"}"#).unwrap(),
            DevicePoll::Denied
        );
        assert_eq!(
            parse_poll(r#"{"error":"expired_token"}"#).unwrap(),
            DevicePoll::Expired
        );
        let t = parse_poll(r#"{"access_token":"gho_secret","token_type":"bearer","scope":"repo"}"#)
            .unwrap();
        let DevicePoll::Token(c) = &t else {
            panic!("no token")
        };
        assert_eq!(c.token, "gho_secret");
        assert!(!format!("{t:?}").contains("gho_secret"));
        assert!(parse_poll(r#"{"error":"incorrect_client_credentials"}"#).is_err());
    }

    #[test]
    fn empty_client_id_is_refused_without_network() {
        assert!(matches!(
            start(GITHUB, " ", "repo"),
            Err(VcsError::Invalid(_))
        ));
    }
}
