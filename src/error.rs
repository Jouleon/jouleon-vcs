//! Error type of jouleon-vcs.

use std::fmt;

/// Errors of workspace operations. Messages never contain credentials.
#[derive(Debug)]
#[non_exhaustive]
pub enum VcsError {
    /// A Git object or reference operation failed (corrupt repository, missing object, ...).
    Git(String),
    /// A file of the working tree could not be read or written.
    Io(std::io::Error),
    /// The folder is not a Jouleon workspace (no Git repository, or no manifest).
    NotAWorkspace(String),
    /// The remote could not be reached or answered with an HTTP error.
    Network(String),
    /// The remote asks for credentials, or rejected the given ones (HTTP 401/403).
    AuthRequired {
        /// The remote URL (without credentials).
        url: String,
    },
    /// The remote answered something that is not valid Git protocol.
    Protocol(String),
    /// The workspace has no remote, or the current branch has no upstream yet.
    NoRemote,
    /// A push was refused because the remote has commits the local branch lacks; pull first.
    NotFastForward {
        /// The remote reference, e.g. `refs/heads/main`.
        reference: String,
    },
    /// The remote refused a reference update; the text is the remote's reason.
    Rejected(String),
    /// The working tree has uncommitted changes that the operation would overwrite.
    UncommittedChanges(Vec<String>),
    /// The arguments are not valid (unknown branch, bad tag name, ...).
    Invalid(String),
    /// [`crate::Workspace::pull`] / [`crate::Workspace::merge_branch`] cannot finish without the
    /// user's choices; the files and their conflicts are in the outcome, this variant is used
    /// where an operation needs a clean merge (e.g. a branch switch).
    Conflicts(usize),
}

impl fmt::Display for VcsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VcsError::Git(m) => write!(f, "git: {m}"),
            VcsError::Io(e) => write!(f, "file access: {e}"),
            VcsError::NotAWorkspace(m) => write!(f, "not a Jouleon workspace: {m}"),
            VcsError::Network(m) => write!(f, "network: {m}"),
            VcsError::AuthRequired { url } => {
                write!(f, "{url} needs credentials (sign in or check the token)")
            }
            VcsError::Protocol(m) => write!(f, "unexpected answer from the remote: {m}"),
            VcsError::NoRemote => write!(f, "the workspace has no remote"),
            VcsError::NotFastForward { reference } => write!(
                f,
                "the remote has newer commits on {reference}; pull before pushing"
            ),
            VcsError::Rejected(m) => write!(f, "the remote refused the update: {m}"),
            VcsError::UncommittedChanges(files) => write!(
                f,
                "uncommitted changes in {} file(s): {}",
                files.len(),
                files.join(", ")
            ),
            VcsError::Invalid(m) => write!(f, "{m}"),
            VcsError::Conflicts(n) => write!(f, "{n} file(s) need a decision before merging"),
        }
    }
}

impl std::error::Error for VcsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            VcsError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for VcsError {
    fn from(e: std::io::Error) -> Self {
        VcsError::Io(e)
    }
}

/// Maps any displayable gix error to [`VcsError::Git`].
pub(crate) trait GitResult<T> {
    fn git(self) -> Result<T, VcsError>;
}

impl<T, E: fmt::Display> GitResult<T> for Result<T, E> {
    fn git(self) -> Result<T, VcsError> {
        self.map_err(|e| VcsError::Git(e.to_string()))
    }
}
