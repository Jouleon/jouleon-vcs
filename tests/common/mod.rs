//! Shared helpers of the integration tests.
#![allow(dead_code)]

use jouleon_io::ProjectDocument;
use jouleon_vcs::{Signature, Workspace};
use serde_json::{json, Value};
use std::path::Path;

/// A small buck project (format 13, inputs only).
pub const BUCK: &str = r#"{"format_version": 13, "name": "Buck 48 V to 12 V", "units": "si",
 "parts": [{"id": "high_side", "library_id": "example-si-100v", "kind": "mosfet"},
           {"id": "low_side", "library_id": "example-si-100v", "kind": "mosfet"}],
 "thermal": {"type": "per_device", "t_ambient": 40.0,
             "devices": [{"part": "high_side", "r_case_ambient": 2.0}, {"part": "low_side", "r_case_ambient": 2.0}]},
 "study": {"type": "buck", "operating_point": {"v_in": 48.0, "v_out": 12.0, "i_out": 20.0, "i_ripple": 4.0, "f_sw": 200000.0},
           "high_side": "high_side", "low_side": "low_side"},
 "simulation": {"mode": "analytic"}}"#;

pub const PROJECT: &str = "projects/buck.jouleon";

pub fn ada() -> Signature {
    Signature {
        name: "Ada".into(),
        email: "ada@example.com".into(),
    }
}

pub fn bob() -> Signature {
    Signature {
        name: "Bob".into(),
        email: "bob@example.com".into(),
    }
}

/// The project in canonical form with `edit` applied.
pub fn project(edit: impl FnOnce(&mut Value)) -> String {
    let mut v: Value = serde_json::from_str(BUCK).unwrap();
    edit(&mut v);
    ProjectDocument::from_json(&v.to_string())
        .unwrap()
        .to_json()
        .unwrap()
}

pub fn set_op(key: &'static str, x: f64) -> impl FnOnce(&mut Value) {
    move |v| v["study"]["operating_point"][key] = json!(x)
}

/// Reads the project of a workspace as JSON.
pub fn read_project(w: &Workspace) -> Value {
    serde_json::from_str(&std::fs::read_to_string(w.root().join(PROJECT)).unwrap()).unwrap()
}

pub fn write(w: &Workspace, path: &str, text: &str) {
    let p = w.root().join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A new bare repository at `dir`.
pub fn bare(dir: &Path) -> String {
    gix::init_bare(dir).unwrap();
    dir.display().to_string()
}

/// Whether the `git` program is available (for interoperability checks).
pub fn has_git() -> bool {
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// `git <args>` in `dir`; stdout.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).into_owned()
}
