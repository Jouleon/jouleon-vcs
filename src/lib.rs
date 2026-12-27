//! # jouleon-vcs
//!
//! Git workspaces for Jouleon (Git support G3, jouleon/jouleon#354; plan
//! `docs/roadmap/git-in-the-app.md` in the umbrella repo). A workspace is an ordinary Git
//! repository with the layout of [`jouleon_io::workspace`]: projects, the user's own library
//! (one record per file) and a manifest. This crate does the Git work for the app, the CLI and
//! the assistant:
//!
//! - [`Workspace::init`], [`Workspace::open`], [`Workspace::clone_from`]: create, open, clone.
//! - [`Workspace::status`], [`Workspace::commit_all`]: local changes and commits.
//! - [`Workspace::fetch`], [`Workspace::pull`], [`Workspace::push`]: sync with a remote over
//!   https (smart HTTP, protocol v0) or with a local bare repository (a path or `file://`).
//! - [`Workspace::merge_branch`] and the merge inside [`Workspace::pull`]: three-way merge of
//!   the trees, where project, library and manifest files merge **by meaning**
//!   ([`jouleon_io::workspace::merge_file`]); only a value changed differently on both sides is
//!   a conflict, resolved by the user ([`Resolutions`]) and merged again. No merge state is left
//!   on disk: an unresolved merge changes nothing.
//! - Branches, annotated tags (released versions), history with readable changes, files at a
//!   revision and "restore as new commit".
//!
//! Git objects, references and history go through `gix` (pure Rust); the network protocol is
//! implemented here ([`http`] for https, local remotes copy objects directly), because `gix`
//! 0.91 cannot push (G0 report, jouleon/jouleon#351). There is no Jouleon server: any Git host
//! works. Credentials come from the caller ([`Credentials`]) and are never written to disk or
//! into error messages.
//!
//! No physics: files are compared and chosen, never recalculated.

#[cfg(feature = "https")]
pub mod device_flow;
mod error;
mod git;
#[cfg(feature = "https")]
pub mod http;
mod merge;
mod pack;
mod path_check;
pub mod pktline;
mod protocol;
mod remote;
mod workspace;

pub use error::VcsError;
pub use merge::{ConflictFile, FileChoice, Resolutions};
pub use remote::Credentials;
pub use workspace::{
    BranchInfo, ChangeStatus, CommitChanges, CommitInfo, FileDiff, FileStatus, PullOutcome,
    PushOutcome, Signature, Status, TagInfo, Workspace,
};
