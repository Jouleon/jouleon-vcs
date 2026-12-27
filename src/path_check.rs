//! Checks of the file names that come from a Git tree before they are used on disk.
//!
//! A tree is data of whoever made the commit; nothing in the object format keeps an entry from
//! being called `..` or `.git`. As in Git (`verify_path` in `read-cache.c`), a path is used in
//! the working tree only if every component is a plain name.

use crate::VcsError;
use gix::validate::path::component::{Error as ComponentError, Options};

/// The rules for this platform. The `.git` spellings of NTFS and HFS+ are refused everywhere,
/// because a workspace moves between systems. The further Windows rules (`\`, `:`, device names
/// such as `NUL`, trailing dots) apply on Windows only: elsewhere these are ordinary names.
const fn options(windows: bool) -> Options {
    Options {
        protect_windows: windows,
        protect_hfs: true,
        protect_ntfs: true,
    }
}

/// Checks a `/` separated path of a tree. Refuses empty components (also a leading `/`), `.`,
/// `..` and every spelling of `.git`; on Windows also what [`options`] lists.
///
/// # Errors
///
/// [`VcsError::Invalid`] naming the path.
pub(crate) fn check(path: &str) -> Result<(), VcsError> {
    check_for(path, cfg!(windows))
}

fn check_for(path: &str, windows: bool) -> Result<(), VcsError> {
    for c in path.split('/') {
        gix::validate::path::component(c.into(), None, options(windows)).map_err(|e| {
            VcsError::Invalid(format!(
                "the file name {path:?} is not allowed in a workspace: {e}"
            ))
        })?;
    }
    Ok(())
}

/// Whether `name` (one component) is a spelling of `.git`. Such a folder belongs to Git and is
/// never part of a workspace, at no depth.
pub(crate) fn is_dot_git(name: &str) -> bool {
    matches!(
        gix::validate::path::component(name.into(), None, options(false)),
        Err(ComponentError::DotGitDir)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_names_pass() {
        for ok in [
            "jouleon-workspace.json",
            ".gitignore",
            ".gitattributes",
            ".github/workflows/ci.yml",
            "projects/buck.jouleon",
            "library/parts/a..b.json",
            "projects/Übertrager 48 V.jouleon",
            "git/notes.md",
        ] {
            assert!(check_for(ok, false).is_ok(), "{ok}");
            assert!(check_for(ok, true).is_ok(), "{ok}");
        }
    }

    #[test]
    fn names_that_leave_the_folder_or_reach_git_are_refused() {
        for bad in [
            "",
            "/abs",
            "a//b",
            "a/",
            ".",
            "..",
            "../x",
            "a/../../x",
            "a/./b",
            ".git",
            ".git/config",
            "a/.git/config",
            ".GIT/config",
            ".git./config",
            ".git /config",
            ".git::$INDEX_ALLOCATION/config",
            "git~1/config",
            ".g\u{200c}it/config",
        ] {
            assert!(check_for(bad, false).is_err(), "{bad:?}");
            assert!(check_for(bad, true).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn windows_only_rules() {
        for name in [
            "..\\x",
            "a\\b",
            "C:\\x",
            "C:x",
            "a:stream",
            "NUL",
            "projects/con.json",
            "x.",
            "x ",
        ] {
            assert!(check_for(name, true).is_err(), "{name:?}");
            assert!(check_for(name, false).is_ok(), "{name:?}");
        }
    }

    #[test]
    fn dot_git_spellings() {
        for n in [".git", ".Git", "GIT~1", ".git "] {
            assert!(is_dot_git(n), "{n:?}");
        }
        for n in [".gitignore", "git", "..", ".github"] {
            assert!(!is_dot_git(n), "{n:?}");
        }
    }
}
