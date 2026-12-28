//! The public workspace API.

use crate::error::GitResult;
use crate::git::{self, Files};
use crate::merge::{merge_trees, ConflictFile, Resolutions, TreeMerge};
use crate::pack::MAX_OBJECT;
use crate::path_check;
use crate::protocol::Command;
use crate::remote::{display_url, Credentials, Remote};
use crate::VcsError;
use gix::objs::tree::{EntryKind, EntryMode};
use gix::objs::Kind;
use gix::ObjectId;
use jouleon_io::workspace::{
    self as ws, FileChange, WorkspaceManifest, CACHE_DIR, GITATTRIBUTES, GITIGNORE, MANIFEST_FILE,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Name of the only remote a workspace uses.
const REMOTE: &str = "origin";

/// Who makes a commit or a tag (time: now, UTC).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// Display name.
    pub name: String,
    /// E-mail address (may be a no-reply address).
    pub email: String,
}

impl Signature {
    fn line(&self) -> String {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        git::signature_line(&self.name, &self.email, secs, 0)
    }
}

/// How a file differs from the last commit or between two commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeStatus {
    /// New file.
    Added,
    /// Changed content.
    Modified,
    /// Removed file.
    Deleted,
}

/// A changed file of the working tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStatus {
    /// Path relative to the workspace root, `/` separated.
    pub path: String,
    /// What changed.
    pub status: ChangeStatus,
}

/// State of the workspace ([`Workspace::status`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    /// Current branch (short name), `None` for a detached HEAD.
    pub branch: Option<String>,
    /// Current commit id (hex), `None` before the first commit.
    pub head: Option<String>,
    /// Remote URL without credentials, `None` without a remote.
    pub remote_url: Option<String>,
    /// `true` if the remote-tracking branch `origin/<branch>` exists (after a fetch or push).
    pub has_upstream: bool,
    /// Local commits the remote-tracking branch lacks.
    pub ahead: usize,
    /// Remote-tracking commits the local branch lacks.
    pub behind: usize,
    /// Uncommitted changes, sorted by path.
    pub changes: Vec<FileStatus>,
}

/// One commit of the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitInfo {
    /// Full id (hex).
    pub id: String,
    /// First line of the message.
    pub summary: String,
    /// Whole message.
    pub message: String,
    /// Author name.
    pub author: String,
    /// Author e-mail.
    pub email: String,
    /// Author time in seconds since the Unix epoch (UTC).
    pub time: i64,
    /// Parent ids (hex); two for a merge.
    pub parents: Vec<String>,
}

/// A file that differs between two revisions, with its readable changes.
#[derive(Debug, Clone, PartialEq)]
pub struct FileDiff {
    /// Path in the workspace.
    pub path: String,
    /// Added, modified or deleted.
    pub status: ChangeStatus,
    /// Readable changes for project, library and manifest files
    /// ([`jouleon_io::workspace::diff_files`]); empty for other files and for added or
    /// deleted files.
    pub changes: Vec<FileChange>,
}

/// A commit with its changed files ([`Workspace::changes`]).
#[derive(Debug, Clone, PartialEq)]
pub struct CommitChanges {
    /// The commit.
    pub commit: CommitInfo,
    /// Files changed against its first parent (all files for the first commit).
    pub files: Vec<FileDiff>,
}

/// A local branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchInfo {
    /// Short name, e.g. `main`.
    pub name: String,
    /// `true` for the checked-out branch.
    pub current: bool,
    /// Commit id (hex).
    pub head: String,
    /// `true` if `origin/<name>` exists.
    pub has_upstream: bool,
}

/// A tag (a released version).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagInfo {
    /// Tag name, e.g. `project/buck/v1.0.0`.
    pub name: String,
    /// Commit id (hex) the tag points at.
    pub commit: String,
    /// The tag message (release notes); empty for a lightweight tag.
    pub message: String,
    /// Tagger time in seconds since the Unix epoch (commit time for a lightweight tag).
    pub time: i64,
}

/// Result of [`Workspace::pull`] and [`Workspace::merge_branch`].
#[derive(Debug, Clone, PartialEq)]
pub enum PullOutcome {
    /// Nothing new.
    UpToDate,
    /// The branch moved forward to the incoming commit (no merge commit needed).
    FastForward {
        /// The new head (hex).
        head: String,
    },
    /// A merge commit joined both sides.
    Merged {
        /// The merge commit (hex).
        head: String,
    },
    /// The merge needs the user's choices; nothing was changed. Call again with
    /// [`Resolutions`] for these files.
    Conflicts(Vec<ConflictFile>),
}

/// Result of [`Workspace::push`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    /// The remote already had the branch at this commit.
    UpToDate,
    /// The remote branch now points at `head` (hex).
    Pushed {
        /// Branch name.
        branch: String,
        /// The pushed commit (hex).
        head: String,
    },
}

/// A Jouleon workspace: a Git repository with a working tree and the layout of
/// [`jouleon_io::workspace`].
pub struct Workspace {
    root: PathBuf,
    repo: gix::Repository,
}

impl std::fmt::Debug for Workspace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Workspace")
            .field("root", &self.root)
            .finish()
    }
}

/// Checks a branch or tag name (a subset of `git check-ref-format`).
fn check_ref_name(what: &str, name: &str) -> Result<(), VcsError> {
    let bad = name.is_empty()
        || name.starts_with('/')
        || name.starts_with('-')
        || name.ends_with('/')
        || name.ends_with('.')
        || name.ends_with(".lock")
        || name.contains("..")
        || name.contains("//")
        || name.contains("@{")
        || name.split('/').any(|c| c.starts_with('.') || c.is_empty())
        || name
            .chars()
            .any(|c| c.is_control() || " ~^:?*[\\".contains(c));
    if bad {
        Err(VcsError::Invalid(format!(
            "`{name}` is not a valid {what} name"
        )))
    } else {
        Ok(())
    }
}

/// Whether a tree entry is a submodule: it names a commit of another repository, not a file.
fn is_submodule(mode: EntryMode) -> bool {
    mode.kind() == EntryKind::Commit
}

/// Whether a tree entry is a symbolic link; its blob is the target.
fn is_link(mode: EntryMode) -> bool {
    mode.kind() == EntryKind::Link
}

/// Whether the folder `dir` is a repository of its own (a submodule, a linked working tree or a
/// clone inside the workspace). Its files belong to that repository.
fn is_repository(dir: &Path) -> bool {
    let git = dir.join(".git");
    git.is_file() || git.join("HEAD").is_file()
}

/// `path` cannot be written because of `what`, which no commit has.
fn in_the_way(path: &str, what: &str) -> VcsError {
    VcsError::Invalid(format!(
        "{path:?} cannot be written: {what:?} is in the way; move it or commit it first"
    ))
}

/// Removes `dir` with the empty folders in it; a folder that holds a file stays.
fn remove_empty_folders(dir: &Path) {
    let mut folders = vec![dir.to_path_buf()];
    let mut k = 0;
    while k < folders.len() {
        if let Ok(entries) = std::fs::read_dir(&folders[k]) {
            let inner = entries.flatten();
            folders.extend(
                inner
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .map(|e| e.path()),
            );
        }
        k += 1;
    }
    for f in folders.iter().rev() {
        let _ = std::fs::remove_dir(f);
    }
}

/// `path` as the file systems of this platform tell names apart: Windows and macOS ignore case.
fn name_key(path: &str) -> String {
    if cfg!(any(windows, target_vendor = "apple")) {
        path.to_lowercase()
    } else {
        path.to_string()
    }
}

/// What to do with the content of the working tree when it is read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Blobs {
    /// Only calculate the ids: nothing is written.
    HashOnly,
    /// Write new and changed files to the object database (for a commit).
    Store,
}

impl Workspace {
    /// Creates a workspace in `root` (created if missing; must not already hold a Git
    /// repository): `git init` with branch `main`, the manifest named `name`, `.gitignore` and
    /// `.gitattributes`, and a first commit by `author`.
    ///
    /// # Errors
    ///
    /// [`VcsError::Invalid`] if `root` already holds a repository or `name` is blank, and file
    /// and Git errors.
    pub fn init(root: &Path, name: &str, author: &Signature) -> Result<Self, VcsError> {
        if root.join(".git").exists() {
            return Err(VcsError::Invalid(format!(
                "{} already holds a Git repository; open or connect it instead",
                root.display()
            )));
        }
        let manifest = WorkspaceManifest::new(name.trim())
            .to_json()
            .map_err(|e| VcsError::Invalid(e.to_string()))?;
        std::fs::create_dir_all(root)?;
        git::init(root).git()?;
        std::fs::write(root.join(".git").join("HEAD"), "ref: refs/heads/main\n")?;
        std::fs::write(root.join(MANIFEST_FILE), manifest)?;
        std::fs::write(root.join(".gitignore"), GITIGNORE)?;
        std::fs::write(root.join(".gitattributes"), GITATTRIBUTES)?;
        let w = Self::open(root)?;
        w.commit_all(&format!("Create workspace {}", name.trim()), author)?;
        Ok(w)
    }

    /// Opens the workspace in `root`.
    ///
    /// # Errors
    ///
    /// [`VcsError::NotAWorkspace`] if `root` is not the top of a Git working tree or has no
    /// `jouleon-workspace.json`.
    pub fn open(root: &Path) -> Result<Self, VcsError> {
        let repo = git::open(root)
            .map_err(|e| VcsError::NotAWorkspace(format!("{}: {e}", root.display())))?;
        let workdir = repo
            .workdir()
            .ok_or_else(|| VcsError::NotAWorkspace("bare repository".into()))?
            .to_path_buf();
        if !workdir.join(MANIFEST_FILE).is_file() {
            return Err(VcsError::NotAWorkspace(format!(
                "{} has no {MANIFEST_FILE}",
                workdir.display()
            )));
        }
        Ok(Workspace {
            root: workdir,
            repo,
        })
    }

    /// Clones the workspace at `url` into `root` (created; must be empty or missing), checks
    /// out the remote's default branch and records `url` (without credentials) as remote.
    ///
    /// # Errors
    ///
    /// [`VcsError::Invalid`] if `root` is not empty, network and authentication errors, and
    /// [`VcsError::NotAWorkspace`] if the cloned repository has no manifest (the folder is
    /// removed again then).
    pub fn clone_from(
        url: &str,
        root: &Path,
        creds: Option<&Credentials>,
    ) -> Result<Self, VcsError> {
        if root.exists() && std::fs::read_dir(root)?.next().is_some() {
            return Err(VcsError::Invalid(format!(
                "{} is not empty",
                root.display()
            )));
        }
        let remote = Remote::connect(url, creds)?;
        let adv = remote.list(false)?;
        std::fs::create_dir_all(root)?;
        let result = (|| {
            let repo = git::init(root).git()?;
            let branch = adv
                .head_symref()
                .or_else(|| {
                    adv.refs
                        .iter()
                        .map(|(n, _)| n.clone())
                        .find(|n| n == "refs/heads/main" || n == "refs/heads/master")
                })
                .or_else(|| {
                    adv.refs
                        .iter()
                        .map(|(n, _)| n.clone())
                        .find(|n| n.starts_with("refs/heads/"))
                })
                .unwrap_or_else(|| "refs/heads/main".into());
            check_ref_name(
                "branch",
                branch.strip_prefix("refs/heads/").unwrap_or_default(),
            )?;
            std::fs::write(repo.git_dir().join("HEAD"), format!("ref: {branch}\n"))?;
            write_remote_config(&repo, &display_url(url))?;
            let repo = git::open(root).git()?;
            let w = Workspace {
                root: root.to_path_buf(),
                repo,
            };
            w.fetch_with(&remote, &adv)?;
            let short = branch.trim_start_matches("refs/heads/");
            if let Some(id) = git::ref_id(&w.repo, &format!("refs/remotes/{REMOTE}/{short}"))? {
                git::set_ref(&w.repo, &branch, id, None, "clone")?;
                let files = git::files(&w.repo, git::commit(&w.repo, id)?.tree)?;
                w.checkout(&Files::new(), &files, |_| Ok(()))?;
            }
            Self::open(root)
        })();
        if result.is_err() {
            let _ = std::fs::remove_dir_all(root);
        }
        result
    }

    /// The workspace folder.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The manifest from the working tree.
    pub fn manifest(&self) -> Result<WorkspaceManifest, VcsError> {
        let text = std::fs::read_to_string(self.root.join(MANIFEST_FILE))?;
        WorkspaceManifest::from_json(&text).map_err(|e| VcsError::Invalid(e.to_string()))
    }

    fn reopen(&mut self) -> Result<(), VcsError> {
        self.repo = git::open(&self.root).git()?;
        Ok(())
    }

    /// Full name of the checked-out branch (`refs/heads/x`), `None` when detached.
    fn head_ref_name(&self) -> Result<Option<String>, VcsError> {
        let text = std::fs::read_to_string(self.repo.git_dir().join("HEAD"))?;
        Ok(text
            .trim()
            .strip_prefix("ref: ")
            .map(|s| s.trim().to_string()))
    }

    /// The checked-out branch (short name), `None` when detached.
    pub fn current_branch(&self) -> Result<Option<String>, VcsError> {
        Ok(self
            .head_ref_name()?
            .map(|n| n.trim_start_matches("refs/heads/").to_string()))
    }

    fn head_id(&self) -> Result<Option<ObjectId>, VcsError> {
        match self.head_ref_name()? {
            Some(name) => git::ref_id(&self.repo, &name),
            None => {
                let text = std::fs::read_to_string(self.repo.git_dir().join("HEAD"))?;
                Ok(ObjectId::from_hex(text.trim().as_bytes()).ok())
            }
        }
    }

    fn head_files(&self) -> Result<Files, VcsError> {
        match self.head_id()? {
            Some(id) => git::files(&self.repo, git::commit(&self.repo, id)?.tree),
            None => Ok(Files::new()),
        }
    }

    /// Resolves a revision (branch, tag, `origin/x`, commit id or prefix) to a commit.
    fn resolve(&self, rev: &str) -> Result<ObjectId, VcsError> {
        for name in [
            format!("refs/heads/{rev}"),
            format!("refs/tags/{rev}"),
            format!("refs/remotes/{rev}"),
            rev.to_string(),
        ] {
            if name.starts_with("refs/") {
                if let Some(id) = git::ref_id(&self.repo, &name)? {
                    return git::peel(&self.repo, id);
                }
            }
        }
        let id = self
            .repo
            .rev_parse_single(rev)
            .map_err(|_| VcsError::Invalid(format!("unknown revision `{rev}`")))?
            .detach();
        git::peel(&self.repo, id)
    }

    /// The files of the working tree that Git would track: everything except `.git` (at any
    /// depth), the results cache, links, folders that are a repository of their own and paths
    /// ignored by `.gitignore`, plus tracked files that exist.
    fn worktree_paths(&self, tracked: &Files) -> Result<Vec<String>, VcsError> {
        let index = self.repo.index_or_empty().git()?;
        let mut excludes = self
            .repo
            .excludes(
                &index,
                None,
                gix::worktree::stack::state::ignore::Source::WorktreeThenIdMappingIfNotSkipped,
            )
            .git()?;
        let mut out = Vec::new();
        let mut stack = vec![PathBuf::new()];
        while let Some(rel) = stack.pop() {
            let dir = self.root.join(&rel);
            for entry in std::fs::read_dir(&dir)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let rel_path = if rel.as_os_str().is_empty() {
                    name.clone()
                } else {
                    // `rel` was put together with `/` here, also on Windows.
                    format!("{}/{name}", rel.to_string_lossy())
                };
                if path_check::is_dot_git(&name) || rel_path == CACHE_DIR {
                    continue;
                }
                let ft = entry.file_type()?;
                let is_dir = ft.is_dir();
                if !is_dir && !ft.is_file() {
                    continue; // links (see `worktree_files`) and special files
                }
                let mode = if is_dir {
                    gix::index::entry::Mode::DIR
                } else {
                    gix::index::entry::Mode::FILE
                };
                let excluded = excludes
                    .at_path(rel_path.as_str(), Some(mode))
                    .map(|p| p.is_excluded())
                    .unwrap_or(false);
                if is_dir {
                    if tracked.get(&rel_path).is_some_and(|e| is_submodule(e.1)) {
                        continue;
                    }
                    let inside = format!("{rel_path}/");
                    let has_tracked = || tracked.keys().any(|t| t.starts_with(&inside));
                    // Versions up to 3.1.8 committed the files of such a repository; those stay.
                    let skipped = excluded || is_repository(&self.root.join(&rel_path));
                    if !skipped || has_tracked() {
                        stack.push(PathBuf::from(&rel_path));
                    }
                } else if !excluded || tracked.contains_key(&rel_path) {
                    out.push(rel_path);
                }
            }
        }
        out.sort();
        Ok(out)
    }

    /// The working tree as files with blob ids.
    ///
    /// Links are not followed and submodules not entered. A tracked link that is still a link
    /// and a tracked submodule (also one whose folder is missing: a clone does not fill it) keep
    /// their entry, so that a commit does not remove them.
    ///
    /// # Errors
    ///
    /// With [`Blobs::Store`], [`VcsError::Invalid`] for a new or changed file over 100 MiB.
    fn worktree_files(&self, tracked: &Files, blobs: Blobs) -> Result<Files, VcsError> {
        let mut out = Files::new();
        for path in self.worktree_paths(tracked)? {
            let data = std::fs::read(self.root.join(&path))?;
            let id = gix::objs::compute_hash(self.repo.object_hash(), Kind::Blob, &data).git()?;
            let known = tracked.get(&path);
            let changed = known.map(|e| e.0) != Some(id);
            if changed && blobs == Blobs::Store {
                if data.len() > MAX_OBJECT {
                    return Err(VcsError::Invalid(format!(
                        "{path} is larger than {} MiB, the most a file of a workspace may have",
                        MAX_OBJECT >> 20
                    )));
                }
                git::write(&self.repo, Kind::Blob, &data)?;
            }
            let mode = match known {
                // A link that is checked out as a file with its target as text stays a link; a
                // file that took the place of a link or a submodule is a file.
                Some(e) if !changed || !(is_link(e.1) || is_submodule(e.1)) => e.1,
                _ => EntryKind::Blob.into(),
            };
            out.insert(path, (id, mode));
        }
        for (path, entry) in tracked {
            let kept = if is_submodule(entry.1) {
                true
            } else {
                is_link(entry.1)
                    && std::fs::symlink_metadata(self.root.join(path))
                        .is_ok_and(|m| m.file_type().is_symlink())
            };
            if kept && !out.contains_key(path) {
                out.insert(path.clone(), *entry);
            }
        }
        Ok(out)
    }

    fn compare(old: &Files, new: &Files) -> Vec<FileStatus> {
        let mut out = Vec::new();
        for (p, e) in new {
            match old.get(p) {
                None => out.push(FileStatus {
                    path: p.clone(),
                    status: ChangeStatus::Added,
                }),
                Some(o) if o.0 != e.0 => out.push(FileStatus {
                    path: p.clone(),
                    status: ChangeStatus::Modified,
                }),
                _ => {}
            }
        }
        for p in old.keys() {
            if !new.contains_key(p) {
                out.push(FileStatus {
                    path: p.clone(),
                    status: ChangeStatus::Deleted,
                });
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }

    /// Branch, head, remote, ahead/behind counts and uncommitted changes. Writes nothing.
    pub fn status(&self) -> Result<Status, VcsError> {
        let head_files = self.head_files()?;
        let work = self.worktree_files(&head_files, Blobs::HashOnly)?;
        let branch = self.current_branch()?;
        let head = self.head_id()?;
        let upstream = match &branch {
            Some(b) => git::ref_id(&self.repo, &format!("refs/remotes/{REMOTE}/{b}"))?,
            None => None,
        };
        let (ahead, behind) = match (head, upstream) {
            (Some(h), Some(u)) => (self.count_only(h, u)?, self.count_only(u, h)?),
            (Some(h), None) => (self.count_only(h, h)?.max(self.history_len(h)?), 0),
            _ => (0, 0),
        };
        Ok(Status {
            branch,
            head: head.map(|h| h.to_string()),
            remote_url: self.remote_url()?,
            has_upstream: upstream.is_some(),
            ahead,
            behind,
            changes: Self::compare(&head_files, &work),
        })
    }

    fn history_len(&self, tip: ObjectId) -> Result<usize, VcsError> {
        let mut seen = HashSet::new();
        let mut stack = vec![tip];
        while let Some(c) = stack.pop() {
            if seen.insert(c) {
                stack.extend(git::commit(&self.repo, c)?.parents);
            }
        }
        Ok(seen.len())
    }

    /// Commits reachable from `a` but not from `b`.
    fn count_only(&self, a: ObjectId, b: ObjectId) -> Result<usize, VcsError> {
        if a == b {
            return Ok(0);
        }
        let mut from_b = HashSet::new();
        let mut stack = vec![b];
        while let Some(c) = stack.pop() {
            if self.repo.has_object(c) && from_b.insert(c) {
                stack.extend(git::commit(&self.repo, c)?.parents);
            }
        }
        let mut n = 0;
        let mut seen = HashSet::new();
        let mut stack = vec![a];
        while let Some(c) = stack.pop() {
            if from_b.contains(&c) || !seen.insert(c) {
                continue;
            }
            n += 1;
            stack.extend(git::commit(&self.repo, c)?.parents);
        }
        Ok(n)
    }

    /// Commits every change of the working tree (new, changed and removed files, except
    /// ignored ones) on the current branch. Submodules and links stay as they are; new links and
    /// folders that are a repository of their own are left out. Returns the new commit id, `None` if nothing
    /// changed.
    ///
    /// # Errors
    ///
    /// [`VcsError::Invalid`] for a new or changed file over 100 MiB, more than 300 000 files and
    /// folders, or folders nested more than 128 deep: other devices could not fetch them.
    pub fn commit_all(
        &self,
        message: &str,
        author: &Signature,
    ) -> Result<Option<String>, VcsError> {
        let head = self.head_id()?;
        let head_files = self.head_files()?;
        let work = self.worktree_files(&head_files, Blobs::Store)?;
        if head.is_some() && Self::compare(&head_files, &work).is_empty() {
            return Ok(None);
        }
        let tree = git::write_files(&self.repo, &work)?;
        let parents: Vec<ObjectId> = head.into_iter().collect();
        let id = git::write_commit(&self.repo, tree, &parents, &author.line(), message)?;
        self.move_head(id, head)?;
        self.write_index(tree)?;
        Ok(Some(id.to_string()))
    }

    /// Points the current branch (or a detached HEAD) at `id`, expecting it at `old`.
    fn move_head(&self, id: ObjectId, old: Option<ObjectId>) -> Result<(), VcsError> {
        match self.head_ref_name()? {
            Some(name) => git::set_ref(&self.repo, &name, id, Some(old), "jouleon"),
            None => {
                std::fs::write(self.repo.git_dir().join("HEAD"), format!("{id}\n"))?;
                Ok(())
            }
        }
    }

    /// Writes `.git/index` for `tree`, so that command-line Git sees a clean working tree.
    fn write_index(&self, tree: ObjectId) -> Result<(), VcsError> {
        let mut index = self.repo.index_from_tree(&tree).git()?;
        index.write(Default::default(), Default::default()).git()?;
        Ok(())
    }

    /// Makes the working tree match `new` (the files of `old`, those of HEAD, that are not in
    /// `new` are removed), then moves HEAD with `move_head` and writes the index for `new`. If the
    /// files or HEAD cannot be written, both stay as they were; an index that cannot be written
    /// is an error, but only command-line Git reads it.
    fn checkout(
        &self,
        old: &Files,
        new: &Files,
        move_head: impl FnOnce(&Self) -> Result<(), VcsError>,
    ) -> Result<(), VcsError> {
        self.check_untracked(old, new)?;
        let tree = git::write_files(&self.repo, new)?;
        self.write_worktree(old, new)?;
        if let Err(e) = move_head(self) {
            let _ = self.write_worktree(new, old);
            return Err(e);
        }
        self.write_index(tree)
    }

    /// Refuses a checkout of `new` over `old` (the files of HEAD) that would overwrite a file
    /// which no commit has. [`Self::require_clean`] does not see all of them: ignored files,
    /// links, and what is inside a submodule or a repository of its own. A checkout does not
    /// write into such a repository at all.
    fn check_untracked(&self, old: &Files, new: &Files) -> Result<(), VcsError> {
        let known: HashSet<String> = old.keys().map(|p| name_key(p)).collect();
        let mut folders: HashMap<&str, bool> = HashMap::new();
        for (path, (id, mode)) in new {
            if old.contains_key(path) || is_submodule(*mode) {
                continue;
            }
            path_check::check(path)?;
            for (at, _) in path.match_indices('/') {
                let folder = &path[..at];
                let foreign = *folders.entry(folder).or_insert_with(|| {
                    let inside = format!("{folder}/");
                    is_repository(&self.root.join(folder))
                        && !old.keys().any(|p| p.starts_with(&inside))
                });
                if foreign {
                    return Err(in_the_way(path, folder));
                }
            }
            let target = self.root.join(path);
            let Ok(meta) = std::fs::symlink_metadata(&target) else {
                continue;
            };
            if meta.is_dir() || known.contains(&name_key(path)) {
                continue; // see `check_place`; a rename that changes only the case
            }
            let same = meta.is_file()
                && gix::objs::compute_hash(
                    self.repo.object_hash(),
                    Kind::Blob,
                    &std::fs::read(&target)?,
                )
                .git()?
                    == *id;
            if !same {
                return Err(in_the_way(path, path));
            }
        }
        Ok(())
    }

    /// The files of `new` that a checkout over `old` has to write, after checking that every
    /// one of them stays inside the workspace and out of `.git`, and that nothing is in its place
    /// that the checkout does not remove itself. Nothing is written if one does not pass.
    fn files_to_write<'a>(
        &self,
        old: &Files,
        new: &'a Files,
    ) -> Result<Vec<(&'a str, ObjectId)>, VcsError> {
        let removed: HashSet<String> = old
            .keys()
            .filter(|p| !new.contains_key(*p))
            .map(|p| name_key(p))
            .collect();
        let mut out = Vec::new();
        for (path, (id, mode)) in new {
            let meta = std::fs::symlink_metadata(self.root.join(path)).ok();
            let there = meta.as_ref().is_some_and(|m| {
                m.is_file() || (is_link(*mode) && m.file_type().is_symlink()) || is_submodule(*mode)
            });
            if there && old.get(path).map(|e| e.0) == Some(*id) {
                continue;
            }
            path_check::check(path)?;
            self.check_parents(path)?;
            // Nothing is written into the folder of a submodule.
            if !(is_submodule(*mode) && meta.is_some_and(|m| m.is_dir())) {
                self.check_place(path, &removed)?;
            }
            if !is_submodule(*mode) {
                out.push((path.as_str(), *id));
            }
        }
        Ok(out)
    }

    /// Refuses `path` if a file has the name of one of its folders, or a folder the name of the
    /// file, unless all that is in the way is in `removed` ([`name_key`]).
    fn check_place(&self, path: &str, removed: &HashSet<String>) -> Result<(), VcsError> {
        for (at, _) in path.match_indices('/') {
            let folder = &path[..at];
            match std::fs::symlink_metadata(self.root.join(folder)) {
                Ok(m) if m.is_dir() => {}
                Ok(_) if removed.contains(&name_key(folder)) => return Ok(()),
                Ok(_) => return Err(in_the_way(path, folder)),
                Err(_) => return Ok(()),
            }
        }
        if !std::fs::symlink_metadata(self.root.join(path)).is_ok_and(|m| m.is_dir()) {
            return Ok(());
        }
        // A folder: it goes away with its last file, so it must hold removed files only. Empty
        // folders are nothing to Git.
        let mut stack = vec![path.to_string()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(self.root.join(&dir))? {
                let entry = entry?;
                let inner = format!("{dir}/{}", entry.file_name().to_string_lossy());
                if entry.file_type()?.is_dir() {
                    stack.push(inner);
                } else if !removed.contains(&name_key(&inner)) {
                    return Err(in_the_way(path, &inner));
                }
            }
        }
        Ok(())
    }

    /// Refuses `path` if one of its folders is a link: the file would land outside the
    /// workspace.
    fn check_parents(&self, path: &str) -> Result<(), VcsError> {
        let mut dir = self.root.clone();
        let mut parts = path.split('/');
        parts.next_back();
        for p in parts {
            dir.push(p);
            if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(VcsError::Invalid(format!(
                    "{path:?} cannot be used: {} is a link",
                    dir.display()
                )));
            }
        }
        Ok(())
    }

    /// Writes the blob `id` to `path` (checked by the caller), through a new file next to it.
    fn write_file(&self, path: &str, id: ObjectId) -> Result<(), VcsError> {
        use std::io::Write;
        let (_, data) = git::read(&self.repo, id)?;
        let target = self.root.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = target.with_extension("jouleon-vcs.tmp");
        // A leftover of an earlier run; `create_new` then never writes through a link.
        let _ = std::fs::remove_file(&tmp);
        std::fs::File::create_new(&tmp)?.write_all(&data)?;
        if std::fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir()) {
            remove_empty_folders(&target);
        }
        std::fs::rename(&tmp, &target)?;
        Ok(())
    }

    /// Makes the working tree match `new` (files of `old` that are not in `new` are removed).
    ///
    /// Old files go first: a file may have become a folder or the other way round, and where the
    /// file system ignores case, `Buck.jouleon` and `buck.jouleon` are the same file. If a step
    /// fails, what was done before is taken back as far as `old` is in the object database; a
    /// symbolic link comes back as a file with its target as text, which `status` takes as the
    /// link.
    fn write_worktree(&self, old: &Files, new: &Files) -> Result<(), VcsError> {
        self.files_to_write(old, new)?;
        let mut done = Vec::new();
        let result = self.write_worktree_steps(old, new, &mut done);
        if result.is_err() {
            for path in done.iter().filter(|p| !old.contains_key(**p)) {
                let _ = self.remove_file(path);
            }
            for path in done {
                if let Some((id, _)) = old.get(path) {
                    let _ = self.write_file(path, *id);
                }
            }
        }
        result
    }

    /// The steps of [`Self::write_worktree`]; `done` gets the path of each file before it is
    /// removed or after it was written.
    fn write_worktree_steps<'a>(
        &self,
        old: &'a Files,
        new: &'a Files,
        done: &mut Vec<&'a str>,
    ) -> Result<(), VcsError> {
        for path in old.keys() {
            // A name that may not be written is not ours to remove either.
            let ours = path_check::check(path).is_ok() && self.check_parents(path).is_ok();
            if ours && !new.contains_key(path) {
                if !is_submodule(old[path].1) {
                    done.push(path);
                }
                self.remove_file(path)?;
            }
        }
        // Read again: where case is ignored, a removed name can also have been that of a file
        // that stays.
        for (path, id) in self.files_to_write(old, new)? {
            self.write_file(path, id)?;
            done.push(path);
        }
        for (path, (_, mode)) in new {
            // As Git does: an empty folder marks a submodule that is not filled.
            if is_submodule(*mode) && self.check_parents(path).is_ok() {
                let target = self.root.join(path);
                // The file that the submodule replaces.
                if std::fs::symlink_metadata(&target).is_ok_and(|m| !m.is_dir()) {
                    done.push(path);
                    std::fs::remove_file(&target)?;
                }
                std::fs::create_dir_all(target)?;
            }
        }
        Ok(())
    }

    /// Removes the file or link `path` (checked by the caller) and the folders that became
    /// empty. The folder of a submodule is only removed if it is empty.
    fn remove_file(&self, path: &str) -> Result<(), VcsError> {
        let target = self.root.join(path);
        match std::fs::symlink_metadata(&target) {
            Ok(m) if m.is_dir() => {
                let _ = std::fs::remove_dir(&target);
            }
            Ok(_) => std::fs::remove_file(&target)?,
            Err(_) => {}
        }
        let mut dir = target.parent();
        while let Some(d) = dir {
            if d == self.root || std::fs::remove_dir(d).is_err() {
                break;
            }
            dir = d.parent();
        }
        Ok(())
    }

    fn require_clean(&self) -> Result<(), VcsError> {
        let head_files = self.head_files()?;
        let work = self.worktree_files(&head_files, Blobs::HashOnly)?;
        let changes = Self::compare(&head_files, &work);
        if changes.is_empty() {
            Ok(())
        } else {
            Err(VcsError::UncommittedChanges(
                changes.into_iter().map(|c| c.path).collect(),
            ))
        }
    }

    // -----------------------------------------------------------------------------------------
    // Remote

    /// The remote URL (`remote.origin.url`), `None` if the workspace has none.
    pub fn remote_url(&self) -> Result<Option<String>, VcsError> {
        let cfg = self.repo.config_snapshot();
        Ok(cfg
            .string(format!("remote.{REMOTE}.url").as_str())
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty()))
    }

    /// Sets the remote URL (credentials in the URL are dropped; pass them to each operation).
    pub fn set_remote(&mut self, url: &str) -> Result<(), VcsError> {
        write_remote_config(&self.repo, &display_url(url))?;
        self.reopen()
    }

    fn connect(&self, creds: Option<&Credentials>) -> Result<Remote, VcsError> {
        let url = self.remote_url()?.ok_or(VcsError::NoRemote)?;
        Remote::connect(&url, creds)
    }

    /// Local commits to tell the remote about.
    fn local_tips(&self) -> Result<Vec<ObjectId>, VcsError> {
        let mut tips: Vec<ObjectId> = Vec::new();
        for prefix in ["refs/heads/", "refs/remotes/", "refs/tags/"] {
            tips.extend(
                git::refs_with_prefix(&self.repo, prefix)?
                    .into_iter()
                    .map(|(_, id)| id),
            );
        }
        tips.sort();
        tips.dedup();
        Ok(tips)
    }

    fn fetch_with(
        &self,
        remote: &Remote,
        adv: &crate::protocol::Advertisement,
    ) -> Result<(), VcsError> {
        let wanted: Vec<ObjectId> = adv
            .refs
            .iter()
            .filter(|(n, _)| n.starts_with("refs/heads/") || n.starts_with("refs/tags/"))
            .map(|(_, id)| *id)
            .collect();
        remote.fetch(&self.repo, adv, &wanted, &self.local_tips()?)?;
        // Remote-tracking branches: update and prune.
        let mut remote_branches = HashSet::new();
        for (name, id) in &adv.refs {
            if let Some(b) = name.strip_prefix("refs/heads/") {
                let local = format!("refs/remotes/{REMOTE}/{b}");
                git::set_ref(&self.repo, &local, *id, None, "fetch")?;
                remote_branches.insert(local);
            } else if name.starts_with("refs/tags/") && git::ref_target(&self.repo, name)?.is_none()
            {
                git::set_ref(&self.repo, name, *id, Some(None), "fetch")?;
            }
        }
        for (name, _) in git::refs_with_prefix(&self.repo, &format!("refs/remotes/{REMOTE}/"))? {
            if !remote_branches.contains(&name) {
                git::delete_ref(&self.repo, &name)?;
            }
        }
        Ok(())
    }

    /// Downloads the remote's branches (as `origin/<name>`) and new tags. Changes no local
    /// branch and no file.
    pub fn fetch(&self, creds: Option<&Credentials>) -> Result<(), VcsError> {
        let remote = self.connect(creds)?;
        let adv = remote.list(false)?;
        self.fetch_with(&remote, &adv)
    }

    /// Fetches and merges `origin/<current branch>` into the current branch ([`Self::merge_commit`]).
    /// The working tree must be clean (commit first).
    pub fn pull(
        &mut self,
        creds: Option<&Credentials>,
        author: &Signature,
        res: &Resolutions,
    ) -> Result<PullOutcome, VcsError> {
        self.pull_then(creds, author, res, |_| {})
    }

    /// [`Self::pull`]; `fetched` runs after the download (tests save a file there).
    fn pull_then(
        &mut self,
        creds: Option<&Credentials>,
        author: &Signature,
        res: &Resolutions,
        fetched: impl FnOnce(&Self),
    ) -> Result<PullOutcome, VcsError> {
        self.require_clean()?;
        self.fetch(creds)?;
        self.reopen()?;
        fetched(self);
        // The download can take long; a file saved meanwhile must not be overwritten below.
        self.require_clean()?;
        let branch = self
            .current_branch()?
            .ok_or_else(|| VcsError::Invalid("no branch is checked out".into()))?;
        let Some(theirs) = git::ref_id(&self.repo, &format!("refs/remotes/{REMOTE}/{branch}"))?
        else {
            return Ok(PullOutcome::UpToDate);
        };
        self.merge_commit(theirs, &format!("Merge {REMOTE}/{branch}"), author, res)
    }

    /// Merges the local branch `name` into the current branch. The working tree must be clean.
    pub fn merge_branch(
        &mut self,
        name: &str,
        author: &Signature,
        res: &Resolutions,
    ) -> Result<PullOutcome, VcsError> {
        self.require_clean()?;
        let theirs = self.resolve(name)?;
        let current = self.current_branch()?.unwrap_or_default();
        self.merge_commit(
            theirs,
            &format!("Merge branch {name} into {current}"),
            author,
            res,
        )
    }

    /// Merges the commit `theirs` into the current branch. The files are written before the
    /// branch moves: if the process is killed in between, the merged state shows as open changes
    /// on the old commit and the next commit and pull keep it. The other way round, the old
    /// files on the new commit would look like changes that undo what was pulled.
    fn merge_commit(
        &mut self,
        theirs: ObjectId,
        message: &str,
        author: &Signature,
        res: &Resolutions,
    ) -> Result<PullOutcome, VcsError> {
        let head_files = self.head_files()?;
        let Some(ours) = self.head_id()? else {
            let files = git::files(&self.repo, git::commit(&self.repo, theirs)?.tree)?;
            self.checkout(&head_files, &files, |w| w.move_head(theirs, None))?;
            return Ok(PullOutcome::FastForward {
                head: theirs.to_string(),
            });
        };
        if git::is_ancestor(&self.repo, theirs, ours)? {
            return Ok(PullOutcome::UpToDate);
        }
        if git::is_ancestor(&self.repo, ours, theirs)? {
            let files = git::files(&self.repo, git::commit(&self.repo, theirs)?.tree)?;
            self.checkout(&head_files, &files, |w| w.move_head(theirs, Some(ours)))?;
            return Ok(PullOutcome::FastForward {
                head: theirs.to_string(),
            });
        }
        let base = match git::merge_base(&self.repo, ours, theirs)? {
            Some(b) => git::files(&self.repo, git::commit(&self.repo, b)?.tree)?,
            None => Files::new(),
        };
        let their_files = git::files(&self.repo, git::commit(&self.repo, theirs)?.tree)?;
        // Before the user is asked about conflicts of a commit that cannot be checked out.
        self.files_to_write(&head_files, &their_files)?;
        self.check_untracked(&head_files, &their_files)?;
        match merge_trees(&self.repo, &base, &head_files, &their_files, res)? {
            TreeMerge::Conflicts(c) => Ok(PullOutcome::Conflicts(c)),
            TreeMerge::Merged(files) => {
                let tree = git::write_files(&self.repo, &files)?;
                let id =
                    git::write_commit(&self.repo, tree, &[ours, theirs], &author.line(), message)?;
                self.checkout(&head_files, &files, |w| w.move_head(id, Some(ours)))?;
                Ok(PullOutcome::Merged {
                    head: id.to_string(),
                })
            }
        }
    }

    /// Pushes the current branch to `origin/<branch>`. Fails with
    /// [`VcsError::NotFastForward`] when the remote has commits the local branch lacks (pull
    /// first).
    pub fn push(&mut self, creds: Option<&Credentials>) -> Result<PushOutcome, VcsError> {
        let branch = self
            .current_branch()?
            .ok_or_else(|| VcsError::Invalid("no branch is checked out".into()))?;
        let head = self
            .head_id()?
            .ok_or_else(|| VcsError::Invalid("nothing to push yet (no commit)".into()))?;
        let remote = self.connect(creds)?;
        let adv = remote.list(true)?;
        let name = format!("refs/heads/{branch}");
        let zero = ObjectId::null(self.repo.object_hash());
        let old = adv.get(&name).unwrap_or(zero);
        if old == head {
            git::set_ref(
                &self.repo,
                &format!("refs/remotes/{REMOTE}/{branch}"),
                head,
                None,
                "push",
            )?;
            return Ok(PushOutcome::UpToDate);
        }
        if old != zero && (!self.repo.has_object(old) || !git::is_ancestor(&self.repo, old, head)?)
        {
            return Err(VcsError::NotFastForward { reference: name });
        }
        let report = remote.push(
            &self.repo,
            &adv,
            &[Command {
                old,
                new: head,
                name: name.clone(),
            }],
        )?;
        check_report(&report, &name)?;
        git::set_ref(
            &self.repo,
            &format!("refs/remotes/{REMOTE}/{branch}"),
            head,
            None,
            "push",
        )?;
        Ok(PushOutcome::Pushed {
            branch,
            head: head.to_string(),
        })
    }

    /// The tags of a remote (`name → commit` hex, peeled), without a workspace: for the "newer
    /// version available" hint of a pinned library.
    pub fn remote_tags(
        url: &str,
        creds: Option<&Credentials>,
    ) -> Result<Vec<(String, String)>, VcsError> {
        let adv = Remote::connect(url, creds)?.list(false)?;
        Ok(adv
            .refs
            .iter()
            .filter_map(|(n, id)| {
                n.strip_prefix("refs/tags/")
                    .map(|t| (t.to_string(), id.to_string()))
            })
            .collect())
    }

    // -----------------------------------------------------------------------------------------
    // Branches

    /// Local branches, sorted by name.
    pub fn branches(&self) -> Result<Vec<BranchInfo>, VcsError> {
        let current = self.current_branch()?;
        let mut out = Vec::new();
        for (name, id) in git::refs_with_prefix(&self.repo, "refs/heads/")? {
            let short = name.trim_start_matches("refs/heads/").to_string();
            out.push(BranchInfo {
                current: current.as_deref() == Some(short.as_str()),
                head: id.to_string(),
                has_upstream: git::ref_id(&self.repo, &format!("refs/remotes/{REMOTE}/{short}"))?
                    .is_some(),
                name: short,
            });
        }
        Ok(out)
    }

    /// Remote-tracking branches (`origin/x` short names without `origin/`) that have no local
    /// branch yet.
    pub fn remote_only_branches(&self) -> Result<Vec<String>, VcsError> {
        let local: HashSet<String> = self.branches()?.into_iter().map(|b| b.name).collect();
        Ok(
            git::refs_with_prefix(&self.repo, &format!("refs/remotes/{REMOTE}/"))?
                .into_iter()
                .map(|(n, _)| {
                    n.trim_start_matches(&format!("refs/remotes/{REMOTE}/"))
                        .to_string()
                })
                .filter(|n| !local.contains(n) && n != "HEAD")
                .collect(),
        )
    }

    /// Creates branch `name` at the current commit (or at `origin/<name>` if that exists and
    /// no local branch does). Does not switch to it.
    pub fn create_branch(&self, name: &str) -> Result<(), VcsError> {
        check_ref_name("branch", name)?;
        let full = format!("refs/heads/{name}");
        if git::ref_id(&self.repo, &full)?.is_some() {
            return Err(VcsError::Invalid(format!("branch `{name}` exists already")));
        }
        let at = match git::ref_id(&self.repo, &format!("refs/remotes/{REMOTE}/{name}"))? {
            Some(id) => id,
            None => self.head_id()?.ok_or_else(|| {
                VcsError::Invalid("commit something before creating a branch".into())
            })?,
        };
        git::set_ref(&self.repo, &full, at, Some(None), "branch")
    }

    /// Switches to branch `name` (created from `origin/<name>` if only that exists). The
    /// working tree must be clean. The files are written before HEAD moves, as in
    /// [`Self::merge_commit`]; if that fails, the files and the branch stay as they were.
    pub fn switch_branch(&mut self, name: &str) -> Result<(), VcsError> {
        self.require_clean()?;
        let full = format!("refs/heads/{name}");
        if git::ref_id(&self.repo, &full)?.is_none() {
            if git::ref_id(&self.repo, &format!("refs/remotes/{REMOTE}/{name}"))?.is_some() {
                self.create_branch(name)?;
            } else {
                return Err(VcsError::Invalid(format!("no branch `{name}`")));
            }
        }
        let old = self.head_files()?;
        let id = git::ref_id(&self.repo, &full)?
            .unwrap_or_else(|| ObjectId::null(self.repo.object_hash()));
        let new = git::files(&self.repo, git::commit(&self.repo, id)?.tree)?;
        self.checkout(&old, &new, |w| {
            std::fs::write(w.repo.git_dir().join("HEAD"), format!("ref: {full}\n"))?;
            Ok(())
        })?;
        self.reopen()
    }

    /// Deletes the local branch `name` (not the current one). Its commits stay reachable from
    /// other branches or the remote if they were merged or pushed.
    pub fn delete_branch(&self, name: &str) -> Result<(), VcsError> {
        if self.current_branch()?.as_deref() == Some(name) {
            return Err(VcsError::Invalid(format!(
                "`{name}` is checked out; switch to another branch first"
            )));
        }
        let full = format!("refs/heads/{name}");
        if git::ref_id(&self.repo, &full)?.is_none() {
            return Err(VcsError::Invalid(format!("no branch `{name}`")));
        }
        git::delete_ref(&self.repo, &full)
    }

    // -----------------------------------------------------------------------------------------
    // Tags

    /// All tags, newest first.
    pub fn tags(&self) -> Result<Vec<TagInfo>, VcsError> {
        let mut out = Vec::new();
        for (name, id) in git::refs_with_prefix(&self.repo, "refs/tags/")? {
            let (kind, data) = git::read(&self.repo, id)?;
            let commit = git::peel(&self.repo, id)?;
            let (message, time) = if kind == Kind::Tag {
                let t = gix::objs::TagRef::from_bytes(&data, self.repo.object_hash()).git()?;
                let time = t.tagger.map(|s| parse_sig(&s.to_string()).2).unwrap_or(0);
                (t.message.to_string(), time)
            } else {
                (
                    String::new(),
                    parse_sig(&git::commit(&self.repo, commit)?.author).2,
                )
            };
            out.push(TagInfo {
                name: name.trim_start_matches("refs/tags/").to_string(),
                commit: commit.to_string(),
                message: message.trim_end().to_string(),
                time,
            });
        }
        out.sort_by(|a, b| b.time.cmp(&a.time).then(b.name.cmp(&a.name)));
        Ok(out)
    }

    /// Creates the annotated tag `name` (e.g. `project/buck/v1.0.0`) at the current commit with
    /// `message` as release notes. Tags are never moved or overwritten.
    pub fn create_tag(
        &self,
        name: &str,
        message: &str,
        author: &Signature,
    ) -> Result<String, VcsError> {
        check_ref_name("tag", name)?;
        let full = format!("refs/tags/{name}");
        if git::ref_target(&self.repo, &full)?.is_some() {
            return Err(VcsError::Invalid(format!("tag `{name}` exists already")));
        }
        let head = self
            .head_id()?
            .ok_or_else(|| VcsError::Invalid("commit something before tagging".into()))?;
        let tag = git::write_tag(&self.repo, head, name, &author.line(), message)?;
        git::set_ref(&self.repo, &full, tag, Some(None), "tag")?;
        Ok(head.to_string())
    }

    /// Pushes tag `name` to the remote (a tag that exists there already is left alone if it
    /// points at the same object, else rejected).
    pub fn push_tag(&self, name: &str, creds: Option<&Credentials>) -> Result<(), VcsError> {
        let full = format!("refs/tags/{name}");
        let id = git::ref_target(&self.repo, &full)?
            .ok_or_else(|| VcsError::Invalid(format!("no tag `{name}`")))?;
        let remote = self.connect(creds)?;
        let adv = remote.list(true)?;
        match adv.get(&full) {
            Some(old) if old == id => return Ok(()),
            Some(_) => {
                return Err(VcsError::Rejected(format!(
                    "the remote has a different tag `{name}`"
                )))
            }
            None => {}
        }
        let zero = ObjectId::null(self.repo.object_hash());
        let report = remote.push(
            &self.repo,
            &adv,
            &[Command {
                old: zero,
                new: id,
                name: full.clone(),
            }],
        )?;
        check_report(&report, &full)
    }

    // -----------------------------------------------------------------------------------------
    // History

    /// Commits of the current branch, newest first (by author time), at most `limit`; with
    /// `path`, only commits that changed that file (against their first parent).
    pub fn log(&self, path: Option<&str>, limit: usize) -> Result<Vec<CommitInfo>, VcsError> {
        let Some(head) = self.head_id()? else {
            return Ok(Vec::new());
        };
        self.log_from(head, path, limit)
    }

    /// [`Self::log`] starting at revision `rev`.
    pub fn log_rev(
        &self,
        rev: &str,
        path: Option<&str>,
        limit: usize,
    ) -> Result<Vec<CommitInfo>, VcsError> {
        self.log_from(self.resolve(rev)?, path, limit)
    }

    fn log_from(
        &self,
        head: ObjectId,
        path: Option<&str>,
        limit: usize,
    ) -> Result<Vec<CommitInfo>, VcsError> {
        // All commits with their parents, then a topological order (every commit before its
        // parents), newest author time first among the commits that are ready.
        let mut data = std::collections::HashMap::new();
        let mut stack = vec![head];
        while let Some(c) = stack.pop() {
            if data.contains_key(&c) {
                continue;
            }
            let d = git::commit(&self.repo, c)?;
            stack.extend(d.parents.iter().copied());
            data.insert(c, d);
        }
        let mut children: std::collections::HashMap<ObjectId, usize> =
            std::collections::HashMap::new();
        for d in data.values() {
            for p in &d.parents {
                *children.entry(*p).or_default() += 1;
            }
        }
        let time = |c: &ObjectId| parse_sig(&data[c].author).2;
        let mut ready: std::collections::BinaryHeap<(i64, ObjectId)> =
            std::collections::BinaryHeap::from([(time(&head), head)]);
        let mut out = Vec::new();
        while let Some((_, c)) = ready.pop() {
            if out.len() >= limit {
                break;
            }
            let d = &data[&c];
            for p in &d.parents {
                let n = children.get_mut(p).expect("counted");
                *n -= 1;
                if *n == 0 {
                    ready.push((time(p), *p));
                }
            }
            if let Some(p) = path {
                let mine = git::files(&self.repo, d.tree)?.get(p).map(|e| e.0);
                let parent = match d.parents.first() {
                    Some(pp) => git::files(&self.repo, data[pp].tree)?.get(p).map(|e| e.0),
                    None => None,
                };
                if mine == parent {
                    continue;
                }
            }
            out.push(self.info(c, d));
        }
        Ok(out)
    }

    fn info(&self, id: ObjectId, d: &git::CommitData) -> CommitInfo {
        let (author, email, time) = parse_sig(&d.author);
        let message = d.message.trim_end().to_string();
        CommitInfo {
            id: id.to_string(),
            summary: message.lines().next().unwrap_or_default().to_string(),
            message,
            author,
            email,
            time,
            parents: d.parents.iter().map(ToString::to_string).collect(),
        }
    }

    /// A commit and its changed files with readable changes, against its first parent.
    pub fn changes(&self, rev: &str) -> Result<CommitChanges, VcsError> {
        let id = self.resolve(rev)?;
        let d = git::commit(&self.repo, id)?;
        let new = git::files(&self.repo, d.tree)?;
        let old = match d.parents.first() {
            Some(p) => git::files(&self.repo, git::commit(&self.repo, *p)?.tree)?,
            None => Files::new(),
        };
        Ok(CommitChanges {
            commit: self.info(id, &d),
            files: self.file_diffs(&old, &new, None, false)?,
        })
    }

    /// Files that differ from revision `from` to revision `to` (`to` = `None`: the working
    /// tree), optionally only `path`, with readable changes. Writes nothing.
    pub fn diff(
        &self,
        from: &str,
        to: Option<&str>,
        path: Option<&str>,
    ) -> Result<Vec<FileDiff>, VcsError> {
        let old = git::files(
            &self.repo,
            git::commit(&self.repo, self.resolve(from)?)?.tree,
        )?;
        let new = match to {
            Some(r) => git::files(&self.repo, git::commit(&self.repo, self.resolve(r)?)?.tree)?,
            None => self.worktree_files(&self.head_files()?, Blobs::HashOnly)?,
        };
        self.file_diffs(&old, &new, path, to.is_none())
    }

    /// Compares two states of the files. `on_disk`: `new` is the working tree, whose content is
    /// not in the object database.
    fn file_diffs(
        &self,
        old: &Files,
        new: &Files,
        only: Option<&str>,
        on_disk: bool,
    ) -> Result<Vec<FileDiff>, VcsError> {
        let mut out = Vec::new();
        for s in Self::compare(old, new) {
            if only.is_some_and(|p| p != s.path) {
                continue;
            }
            let is_file = |f: &Files| {
                f.get(&s.path)
                    .is_some_and(|e| !is_submodule(e.1) && !is_link(e.1))
            };
            let changes = if s.status == ChangeStatus::Modified && is_file(old) && is_file(new) {
                let kind = ws::file_kind(&s.path);
                let before = git::read(&self.repo, old[&s.path].0)?.1;
                let after = if on_disk {
                    std::fs::read(self.root.join(&s.path))?
                } else {
                    git::read(&self.repo, new[&s.path].0)?.1
                };
                ws::diff_files(
                    kind,
                    &String::from_utf8_lossy(&before),
                    &String::from_utf8_lossy(&after),
                )
                .unwrap_or_default()
            } else {
                Vec::new()
            };
            out.push(FileDiff {
                path: s.path,
                status: s.status,
                changes,
            });
        }
        Ok(out)
    }

    /// The content of `path` at revision `rev`, `None` if the file does not exist there (or is a
    /// submodule).
    pub fn file_at(&self, rev: &str, path: &str) -> Result<Option<String>, VcsError> {
        let files = git::files(
            &self.repo,
            git::commit(&self.repo, self.resolve(rev)?)?.tree,
        )?;
        match files.get(path).filter(|e| !is_submodule(e.1)) {
            Some((id, _)) => {
                let (_, data) = git::read(&self.repo, *id)?;
                Ok(Some(String::from_utf8_lossy(&data).into_owned()))
            }
            None => Ok(None),
        }
    }

    /// The paths of all files at revision `rev` that start with `prefix` (e.g.
    /// `library/parts/`; empty for all), sorted.
    pub fn files_at(&self, rev: &str, prefix: &str) -> Result<Vec<String>, VcsError> {
        let files = git::files(
            &self.repo,
            git::commit(&self.repo, self.resolve(rev)?)?.tree,
        )?;
        Ok(files
            .keys()
            .filter(|p| p.starts_with(prefix))
            .cloned()
            .collect())
    }

    /// Throws away uncommitted changes: changed and deleted files get their committed content
    /// back, new files are removed. `paths` limits this to those files; `None` means all.
    /// Returns the paths that changed on disk.
    pub fn discard_changes(&self, paths: Option<&[String]>) -> Result<Vec<String>, VcsError> {
        let head = self.head_files()?;
        let work = self.worktree_files(&head, Blobs::HashOnly)?;
        let mut changed: Vec<String> = Self::compare(&head, &work)
            .into_iter()
            .map(|c| c.path)
            .collect();
        if let Some(only) = paths {
            changed.retain(|p| only.contains(p));
        }
        if changed.is_empty() {
            return Ok(changed);
        }
        // `checkout` writes `new` over `old`; untouched paths keep their worktree state.
        let mut old = Files::new();
        let mut new = head.clone();
        for p in &changed {
            if let Some(e) = work.get(p) {
                old.insert(p.clone(), *e);
            }
        }
        for (p, e) in &work {
            if !changed.contains(p) {
                old.insert(p.clone(), *e);
                new.insert(p.clone(), *e);
            }
        }
        for p in head.keys() {
            if !changed.contains(p) && !work.contains_key(p) {
                // Deleted on disk but not discarded: keep it deleted.
                new.remove(p);
            }
        }
        self.write_worktree(&old, &new)?;
        // The index reflects HEAD, as after every commit.
        let tree = git::commit(
            &self.repo,
            self.head_id()?
                .ok_or_else(|| VcsError::Invalid("the workspace has no commit yet".into()))?,
        )?
        .tree;
        self.write_index(tree)?;
        Ok(changed)
    }

    /// Creates an empty bare repository at `dir` that can serve as the remote of a workspace,
    /// e.g. a folder on a network drive (`Workspace::set_remote(dir)`).
    ///
    /// # Errors
    ///
    /// [`VcsError::Invalid`] if `dir` exists and is not empty.
    pub fn init_bare_remote(dir: &Path) -> Result<(), VcsError> {
        if dir.exists() && std::fs::read_dir(dir)?.next().is_some() {
            return Err(VcsError::Invalid(format!("{} is not empty", dir.display())));
        }
        std::fs::create_dir_all(dir)?;
        gix::init_bare(dir).git()?;
        std::fs::write(dir.join("HEAD"), "ref: refs/heads/main\n")?;
        Ok(())
    }

    /// Restores `path` to its state at revision `rev` (removes it if it did not exist there)
    /// and commits that as a new commit; history is never rewritten. Other uncommitted changes
    /// stay uncommitted. Returns the new commit, `None` if the current commit already has that
    /// state; a file that was deleted without a commit is then written again.
    ///
    /// # Errors
    ///
    /// [`VcsError::UncommittedChanges`] if the file has content that is in neither of the two
    /// versions and would be lost (commit or discard it first); [`VcsError::Invalid`] if `path`
    /// leaves the workspace or is a submodule, or if neither `rev` nor the current commit has
    /// that file; file and Git errors.
    pub fn restore(
        &self,
        rev: &str,
        path: &str,
        author: &Signature,
    ) -> Result<Option<String>, VcsError> {
        path_check::check(path)?;
        self.check_parents(path)?;
        let at = git::files(
            &self.repo,
            git::commit(&self.repo, self.resolve(rev)?)?.tree,
        )?;
        let head = self.head_id()?;
        let head_files = self.head_files()?;
        if !at.contains_key(path) && !head_files.contains_key(path) {
            return Err(VcsError::Invalid(format!(
                "`{path}` is neither in {rev} nor in the current version"
            )));
        }
        let versions = [head_files.get(path), at.get(path)];
        if versions.iter().flatten().any(|e| is_submodule(e.1)) {
            return Err(VcsError::Invalid(format!(
                "`{path}` is a submodule; restore it with Git"
            )));
        }
        self.require_known_content(path, versions)?;
        let mut files = head_files.clone();
        match at.get(path) {
            Some(e) => {
                files.insert(path.to_string(), *e);
            }
            None => {
                files.remove(path);
            }
        }
        // Working tree: write or remove the file.
        match at.get(path) {
            Some((id, _)) => self.write_file(path, *id)?,
            None => self.remove_file(path)?,
        }
        if files == head_files {
            return Ok(None);
        }
        let tree = git::write_files(&self.repo, &files)?;
        let short: String = rev.chars().take(12).collect();
        let id = git::write_commit(
            &self.repo,
            tree,
            &head.into_iter().collect::<Vec<_>>(),
            &author.line(),
            &format!("Restore {path} from {short}"),
        )?;
        self.move_head(id, head)?;
        self.write_index(tree)?;
        Ok(Some(id.to_string()))
    }

    /// Refuses with [`VcsError::UncommittedChanges`] if `path` holds something on disk that is
    /// none of `versions`. A missing file holds nothing.
    fn require_known_content(
        &self,
        path: &str,
        versions: [Option<&(ObjectId, EntryMode)>; 2],
    ) -> Result<(), VcsError> {
        let target = self.root.join(path);
        let Ok(meta) = std::fs::symlink_metadata(&target) else {
            return Ok(());
        };
        let known = if meta.file_type().is_symlink() {
            versions[0].is_some_and(|e| is_link(e.1))
        } else if meta.is_file() {
            let data = std::fs::read(&target)?;
            let id = gix::objs::compute_hash(self.repo.object_hash(), Kind::Blob, &data).git()?;
            versions.iter().flatten().any(|e| e.0 == id)
        } else {
            false
        };
        if known {
            Ok(())
        } else {
            Err(VcsError::UncommittedChanges(vec![path.to_string()]))
        }
    }

    /// The URL of the host's page to open a pull/merge request from `branch` into `base`, for
    /// GitHub, GitLab and Gitea style hosts; `None` for other remotes.
    pub fn pull_request_url(&self, branch: &str, base: &str) -> Result<Option<String>, VcsError> {
        let Some(url) = self.remote_url()? else {
            return Ok(None);
        };
        Ok(compare_url(&url, branch, base))
    }
}

/// Compare/merge-request page of a hosted repository.
pub(crate) fn compare_url(remote: &str, branch: &str, base: &str) -> Option<String> {
    let url = display_url(remote);
    let web = url
        .strip_suffix(".git")
        .unwrap_or(&url)
        .trim_end_matches('/');
    if !web.starts_with("https://") {
        return None;
    }
    let host = web
        .trim_start_matches("https://")
        .split('/')
        .next()
        .unwrap_or("");
    if host.contains("gitlab") {
        Some(format!(
            "{web}/-/merge_requests/new?merge_request[source_branch]={branch}&merge_request[target_branch]={base}"
        ))
    } else if host == "github.com" || host.contains("github") {
        Some(format!("{web}/compare/{base}...{branch}?expand=1"))
    } else {
        // Gitea / Forgejo / Codeberg
        Some(format!("{web}/compare/{base}...{branch}"))
    }
}

/// Name, e-mail and time of a signature `Name <email> 1700000000 +0100`.
fn parse_sig(s: &str) -> (String, String, i64) {
    let (name, rest) = s.split_once('<').unwrap_or((s, ""));
    let (email, rest) = rest.split_once('>').unwrap_or((rest, ""));
    let time = rest
        .split_whitespace()
        .next()
        .and_then(|t| t.parse().ok())
        .unwrap_or(0);
    (name.trim().to_string(), email.trim().to_string(), time)
}

fn check_report(report: &[(String, Result<(), String>)], name: &str) -> Result<(), VcsError> {
    match report.iter().find(|(n, _)| n == name) {
        Some((_, Ok(()))) => Ok(()),
        Some((_, Err(reason)))
            if reason.contains("fast-forward")
                || reason.contains("fetch first")
                || reason.contains("stale") =>
        {
            Err(VcsError::NotFastForward {
                reference: name.to_string(),
            })
        }
        Some((_, Err(reason))) => Err(VcsError::Rejected(format!("{name}: {reason}"))),
        None => Err(VcsError::Protocol(format!(
            "no status for {name} in the push response"
        ))),
    }
}

/// Writes `remote.origin.url`/`fetch` to the repository's config file.
fn write_remote_config(repo: &gix::Repository, url: &str) -> Result<(), VcsError> {
    let path = repo.git_dir().join("config");
    let mut file =
        gix::config::File::from_path_no_includes(path.clone(), gix::config::Source::Local).git()?;
    file.set_raw_value_by("remote", Some(REMOTE.into()), "url", url)
        .git()?;
    file.set_raw_value_by(
        "remote",
        Some(REMOTE.into()),
        "fetch",
        format!("+refs/heads/*:refs/remotes/{REMOTE}/*").as_str(),
    )
    .git()?;
    let mut out = Vec::new();
    file.write_to(&mut out)?;
    std::fs::write(&path, out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ref_names_are_checked() {
        for ok in [
            "main",
            "feature/fsw-250k",
            "project/buck/v1.0.0",
            "library/v1.3.0",
        ] {
            assert!(check_ref_name("tag", ok).is_ok(), "{ok}");
        }
        for bad in [
            "", "a b", "a..b", "-x", "x/", "x.lock", ".hidden", "a/.b", "a:b", "a~1", "a//b",
        ] {
            assert!(check_ref_name("tag", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn compare_urls_per_host() {
        assert_eq!(
            compare_url("https://github.com/acme/ws.git", "feat", "main").unwrap(),
            "https://github.com/acme/ws/compare/main...feat?expand=1"
        );
        assert!(compare_url("https://gitlab.com/acme/ws", "feat", "main")
            .unwrap()
            .contains("/-/merge_requests/new?"));
        assert_eq!(
            compare_url("https://codeberg.org/acme/ws", "feat", "main").unwrap(),
            "https://codeberg.org/acme/ws/compare/main...feat"
        );
        assert_eq!(compare_url("/srv/git/ws.git", "a", "b"), None);
        assert_eq!(
            compare_url("https://bob:tok@github.com/acme/ws", "f", "main").unwrap(),
            "https://github.com/acme/ws/compare/main...f?expand=1"
        );
    }

    #[test]
    fn signatures_parse() {
        assert_eq!(
            parse_sig("Ada Lovelace <ada@example.com> 1700000000 +0100"),
            (
                "Ada Lovelace".into(),
                "ada@example.com".into(),
                1_700_000_000
            )
        );
    }

    /// A file saved while the download runs stops the pull; the saved text stays as it is.
    #[test]
    fn a_file_saved_during_the_download_is_not_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let me = Signature {
            name: "Ada".into(),
            email: "ada@example.com".into(),
        };
        let remote = tmp.path().join("remote.git");
        Workspace::init_bare_remote(&remote).unwrap();
        let url = remote.display().to_string();
        let mut a = Workspace::init(&tmp.path().join("a"), "Team", &me).unwrap();
        a.set_remote(&url).unwrap();
        a.push(None).unwrap();
        let mut b = Workspace::clone_from(&url, &tmp.path().join("b"), None).unwrap();

        let file = "projects/notes.md";
        std::fs::create_dir_all(a.root().join("projects")).unwrap();
        std::fs::write(a.root().join(file), "from A").unwrap();
        a.commit_all("Add notes", &me).unwrap().unwrap();
        a.push(None).unwrap();

        let before = b.status().unwrap().head;
        let pulled = b.pull_then(None, &me, &Resolutions::default(), |w| {
            std::fs::create_dir_all(w.root().join("projects")).unwrap();
            std::fs::write(w.root().join(file), "from B").unwrap();
        });
        assert!(matches!(pulled, Err(VcsError::UncommittedChanges(_))));
        assert_eq!(
            std::fs::read_to_string(b.root().join(file)).unwrap(),
            "from B"
        );
        assert_eq!(b.status().unwrap().head, before);
    }
}
