//! Fetch and push over smart HTTP against `git http-backend` (Git's own server, run as CGI by a
//! tiny HTTP server in this test), with and without basic authentication (Git support G3,
//! jouleon/jouleon#354). Skipped where the `git` program is not installed.
#![cfg(feature = "https")]

mod common;
use common::*;
use jouleon_vcs::{Credentials, PullOutcome, PushOutcome, Resolutions, VcsError, Workspace};
use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Serves the repositories below `root` over HTTP; with `auth`, every request needs it.
fn serve(root: PathBuf, auth: Option<(&'static str, &'static str)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let root = root.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut parts = line.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let target = parts.next().unwrap_or("").to_string();
                let mut headers = Vec::new();
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    let h = h.trim_end().to_string();
                    if h.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        headers.push((k.trim().to_lowercase(), v.trim().to_string()));
                    }
                }
                let header = |k: &str| headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
                let len: usize = header("content-length")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();
                if let Some((user, pass)) = auth {
                    let want = format!("Basic {}", b64(&format!("{user}:{pass}")));
                    if header("authorization").as_deref() != Some(want.as_str()) {
                        let _ = stream.write_all(
                            b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"git\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        return;
                    }
                }
                let (path, query) = target.split_once('?').unwrap_or((&target, ""));
                let mut child = Command::new("git")
                    .arg("http-backend")
                    .env("GIT_PROJECT_ROOT", &root)
                    .env("GIT_HTTP_EXPORT_ALL", "1")
                    .env("REQUEST_METHOD", &method)
                    .env("PATH_INFO", path)
                    .env("QUERY_STRING", query)
                    .env("CONTENT_TYPE", header("content-type").unwrap_or_default())
                    .env("CONTENT_LENGTH", len.to_string())
                    .env("REMOTE_USER", "tester")
                    .env("REMOTE_ADDR", "127.0.0.1")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                child.stdin.take().unwrap().write_all(&body).unwrap();
                let out = child.wait_with_output().unwrap().stdout;
                let split = out
                    .windows(4)
                    .position(|w| w == b"\r\n\r\n")
                    .map(|i| (i, 4))
                    .or_else(|| out.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2)))
                    .unwrap_or((out.len(), 0));
                let head = String::from_utf8_lossy(&out[..split.0]).to_string();
                let payload = &out[split.0 + split.1..];
                let mut status = "200 OK".to_string();
                let mut resp = String::new();
                for h in head.lines() {
                    if let Some(s) = h.strip_prefix("Status:") {
                        status = s.trim().to_string();
                    } else if !h.trim().is_empty() {
                        resp.push_str(h.trim_end());
                        resp.push_str("\r\n");
                    }
                }
                let _ = stream.write_all(
                    format!("HTTP/1.1 {status}\r\n{resp}Content-Length: {}\r\nConnection: close\r\n\r\n", payload.len())
                        .as_bytes(),
                );
                let _ = stream.write_all(payload);
            });
        }
    });
    format!("http://{addr}")
}

fn b64(s: &str) -> String {
    // Test-only encoder (the crate's own is private).
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let d = s.as_bytes();
    let mut o = String::new();
    for c in d.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            o.push(if i <= c.len() {
                T[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    o
}

#[test]
fn two_devices_sync_over_http() {
    if !has_git() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    bare(&tmp.path().join("team.git"));
    let base = serve(tmp.path().to_path_buf(), None);
    let url = format!("{base}/team.git");

    let mut a = Workspace::init(&tmp.path().join("a"), "Team", &ada()).unwrap();
    write(&a, PROJECT, &project(|_| {}));
    a.commit_all("Add buck", &ada()).unwrap();
    a.set_remote(&url).unwrap();
    assert!(matches!(a.push(None).unwrap(), PushOutcome::Pushed { .. }));
    let mut b = Workspace::clone_from(&url, &tmp.path().join("b"), None).unwrap();
    assert_eq!(read_project(&b), read_project(&a));

    write(&a, PROJECT, &project(set_op("f_sw", 250e3)));
    a.commit_all("f_sw", &ada()).unwrap();
    a.push(None).unwrap();
    write(&b, PROJECT, &project(set_op("v_in", 60.0)));
    b.commit_all("v_in", &bob()).unwrap();
    assert!(matches!(b.push(None), Err(VcsError::NotFastForward { .. })));
    assert!(matches!(
        b.pull(None, &bob(), &Resolutions::default()).unwrap(),
        PullOutcome::Merged { .. }
    ));
    b.push(None).unwrap();
    a.pull(None, &ada(), &Resolutions::default()).unwrap();
    assert_eq!(read_project(&a), read_project(&b));
    assert_eq!(
        read_project(&a)["study"]["operating_point"]["v_in"],
        json!(60.0)
    );

    a.create_tag("project/buck/v1.0.0", "release", &ada())
        .unwrap();
    a.push_tag("project/buck/v1.0.0", None).unwrap();
    let tags = Workspace::remote_tags(&url, None).unwrap();
    assert_eq!(tags[0].0, "project/buck/v1.0.0");
    git(
        &tmp.path().join("team.git"),
        &["fsck", "--strict", "--no-dangling"],
    );
}

#[test]
fn credentials_are_sent_and_errors_do_not_leak_them() {
    if !has_git() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    bare(&tmp.path().join("private.git"));
    let base = serve(tmp.path().to_path_buf(), Some(("lukas", "s3cret-token")));
    let url = format!("{base}/private.git");
    let mut a = Workspace::init(&tmp.path().join("a"), "Private", &ada()).unwrap();
    a.set_remote(&url).unwrap();
    let err = a.push(None).unwrap_err();
    assert!(matches!(err, VcsError::AuthRequired { .. }), "{err}");
    let wrong = Credentials {
        username: "lukas".into(),
        token: "wrong".into(),
    };
    let err = a.push(Some(&wrong)).unwrap_err();
    assert!(matches!(err, VcsError::AuthRequired { .. }));
    assert!(!err.to_string().contains("wrong"));
    let good = Credentials {
        username: "lukas".into(),
        token: "s3cret-token".into(),
    };
    assert!(!format!("{good:?}").contains("s3cret"));
    assert!(matches!(
        a.push(Some(&good)).unwrap(),
        PushOutcome::Pushed { .. }
    ));
    // Credentials in the URL are used, but not stored in the config.
    let with_user = url.replace("http://", "http://lukas:s3cret-token@");
    let b = Workspace::clone_from(&with_user, &tmp.path().join("b"), None).unwrap();
    assert_eq!(b.remote_url().unwrap().as_deref(), Some(url.as_str()));
    let config = std::fs::read_to_string(b.root().join(".git/config")).unwrap();
    assert!(!config.contains("s3cret"));
}

/// Fetch from a public GitHub repository over https (real TLS, real smart HTTP server).
/// Runs only with `JOULEON_VCS_NETWORK_TESTS=1`, so CI and offline machines skip it.
#[test]
fn fetches_from_github_over_https() {
    if std::env::var("JOULEON_VCS_NETWORK_TESTS").as_deref() != Ok("1") {
        return;
    }
    let tags = Workspace::remote_tags("https://github.com/jouleon/jouleon-ci", None).unwrap();
    assert!(tags.iter().any(|(t, _)| t == "v1"), "{tags:?}");
    // A whole clone: the pack download and checkout work; the repository is no workspace, so
    // the clone is refused at the end and its folder removed.
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("ci");
    let err =
        Workspace::clone_from("https://github.com/jouleon/jouleon-ci.git", &dir, None).unwrap_err();
    assert!(matches!(err, VcsError::NotAWorkspace(_)), "{err}");
    assert!(!dir.exists());
}

/// A server that never stops sending: the client gives up at its limit instead of filling the
/// memory.
#[test]
fn an_endless_answer_is_cut_off() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/x.git", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        while request.read_line(&mut line).unwrap() > 2 {
            line.clear();
        }
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/x-git-upload-pack-advertisement\r\nConnection: close\r\n\r\n",
        );
        let block = vec![b'0'; 1 << 20];
        let mut sent = 0;
        // 64 MiB is far more than the client takes.
        while sent < 64 && stream.write_all(&block).is_ok() {
            sent += 1;
        }
        sent
    });
    let err = Workspace::remote_tags(&url, None).unwrap_err();
    assert!(err.to_string().contains("larger than 16 MiB"), "{err}");
    assert!(server.join().unwrap() < 64);
}
