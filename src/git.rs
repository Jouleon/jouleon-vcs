//! Small helpers over `gix`: raw object access, commits and tags written as Git text, trees
//! flattened to path maps and built back from them.

use crate::error::GitResult;
use crate::VcsError;
use gix::objs::tree::{EntryKind, EntryMode};
use gix::objs::Kind;
use gix::ObjectId;
use std::collections::BTreeMap;

/// A tree flattened to `path → (blob id, mode)`; paths use `/`.
pub(crate) type Files = BTreeMap<String, (ObjectId, EntryMode)>;

/// Raw object: kind and data.
pub(crate) fn read(repo: &gix::Repository, id: ObjectId) -> Result<(Kind, Vec<u8>), VcsError> {
    let o = repo.find_object(id).git()?;
    Ok((o.kind, o.data.clone()))
}

/// Writes a raw object and returns its id.
pub(crate) fn write(repo: &gix::Repository, kind: Kind, data: &[u8]) -> Result<ObjectId, VcsError> {
    use gix::objs::Write;
    repo.objects.write_buf(kind, data).git()
}

/// A commit's tree and parents.
pub(crate) struct CommitData {
    pub tree: ObjectId,
    pub parents: Vec<ObjectId>,
    pub author: String,
    pub message: String,
}

pub(crate) fn commit(repo: &gix::Repository, id: ObjectId) -> Result<CommitData, VcsError> {
    let (kind, data) = read(repo, id)?;
    if kind != Kind::Commit {
        return Err(VcsError::Invalid(format!("{id} is not a commit")));
    }
    let c = gix::objs::CommitRef::from_bytes(&data, repo.object_hash()).git()?;
    Ok(CommitData {
        tree: c.tree(),
        parents: c.parents().collect(),
        author: c.author.to_string(),
        message: c.message.to_string(),
    })
}

/// Follows annotated tags to the object they point at.
pub(crate) fn peel(repo: &gix::Repository, mut id: ObjectId) -> Result<ObjectId, VcsError> {
    for _ in 0..16 {
        let (kind, data) = read(repo, id)?;
        if kind != Kind::Tag {
            return Ok(id);
        }
        let t = gix::objs::TagRef::from_bytes(&data, repo.object_hash()).git()?;
        id = t.target();
    }
    Err(VcsError::Git("tag chain too long".into()))
}

/// Signature line value: `Name <email> <seconds> <+hhmm>`.
pub(crate) fn signature_line(name: &str, email: &str, seconds: i64, offset_minutes: i32) -> String {
    let clean = |s: &str| s.replace(['<', '>', '\n', '\r'], "");
    let sign = if offset_minutes < 0 { '-' } else { '+' };
    let off = offset_minutes.unsigned_abs();
    format!(
        "{} <{}> {seconds} {sign}{:02}{:02}",
        clean(name).trim(),
        clean(email).trim(),
        off / 60,
        off % 60
    )
}

/// Writes a commit object.
pub(crate) fn write_commit(
    repo: &gix::Repository,
    tree: ObjectId,
    parents: &[ObjectId],
    signature: &str,
    message: &str,
) -> Result<ObjectId, VcsError> {
    let mut s = format!("tree {tree}\n");
    for p in parents {
        s.push_str(&format!("parent {p}\n"));
    }
    s.push_str(&format!("author {signature}\ncommitter {signature}\n\n"));
    s.push_str(message.trim_end());
    s.push('\n');
    write(repo, Kind::Commit, s.as_bytes())
}

/// Writes an annotated tag object for commit `target`.
pub(crate) fn write_tag(
    repo: &gix::Repository,
    target: ObjectId,
    name: &str,
    signature: &str,
    message: &str,
) -> Result<ObjectId, VcsError> {
    let mut s = format!("object {target}\ntype commit\ntag {name}\ntagger {signature}\n\n");
    s.push_str(message.trim_end());
    s.push('\n');
    write(repo, Kind::Tag, s.as_bytes())
}

/// Most entries (files and folders, with repetitions) of one commit's tree.
const MAX_ENTRIES: usize = 300_000;
/// Deepest nesting of folders. Below the longest path of every supported system.
const MAX_DEPTH: usize = 128;
/// Most bytes of all paths of one commit's tree together (32 MiB).
const MAX_PATH_BYTES: usize = 32 << 20;

/// Counts the entries of a tree and refuses one that is too large. A few KiB of trees that
/// name each other many times would otherwise unfold to any number of paths.
#[derive(Default)]
struct TreeSize {
    entries: usize,
    path_bytes: usize,
}

impl TreeSize {
    fn add(&mut self, path: &str) -> Result<(), VcsError> {
        self.entries += 1;
        self.path_bytes += path.len();
        if self.entries > MAX_ENTRIES || self.path_bytes > MAX_PATH_BYTES {
            return Err(VcsError::Invalid(format!(
                "too many files for a workspace: at most {MAX_ENTRIES} files and folders"
            )));
        }
        Ok(())
    }
}

fn too_deep() -> VcsError {
    VcsError::Invalid(format!(
        "folders are nested too deeply for a workspace: at most {MAX_DEPTH} levels"
    ))
}

/// Flattens the tree `tree` to its files (blobs, links and submodule entries; no trees).
///
/// # Errors
///
/// [`VcsError::Invalid`] for a tree with more than [`MAX_ENTRIES`] entries or [`MAX_DEPTH`]
/// levels.
pub(crate) fn files(repo: &gix::Repository, tree: ObjectId) -> Result<Files, VcsError> {
    let mut out = Files::new();
    let mut size = TreeSize::default();
    let mut stack = vec![(tree, String::new(), 0)];
    while let Some((tree, prefix, depth)) = stack.pop() {
        let (_, data) = read(repo, tree)?;
        let t = gix::objs::TreeRef::from_bytes(&data, repo.object_hash()).git()?;
        for e in t.entries {
            let mut path = format!("{prefix}{}", e.filename);
            size.add(&path)?;
            if e.mode.is_tree() {
                if depth == MAX_DEPTH {
                    return Err(too_deep());
                }
                path.push('/');
                stack.push((e.oid.to_owned(), path, depth + 1));
            } else {
                out.insert(path, (e.oid.to_owned(), e.mode));
            }
        }
    }
    Ok(out)
}

/// Every tree id of `tree` (itself and its subtrees) and every entry id below it.
pub(crate) fn tree_closure(
    repo: &gix::Repository,
    tree: ObjectId,
    out: &mut std::collections::HashSet<ObjectId>,
) -> Result<(), VcsError> {
    let mut stack = vec![tree];
    while let Some(tree) = stack.pop() {
        if !out.insert(tree) {
            continue;
        }
        let (_, data) = read(repo, tree)?;
        let t = gix::objs::TreeRef::from_bytes(&data, repo.object_hash()).git()?;
        for e in t.entries {
            if e.mode.is_tree() {
                // Known trees are left out here already, so that the stack stays small.
                if !out.contains(e.oid) {
                    stack.push(e.oid.to_owned());
                }
            } else if e.mode.kind() != EntryKind::Commit {
                out.insert(e.oid.to_owned());
            }
        }
    }
    Ok(())
}

/// Builds and writes the trees for `files` and returns the root tree id.
///
/// # Errors
///
/// [`VcsError::Invalid`] for more files or folders than [`files`] reads back, and for a name
/// that is a file and a folder at once (each side of a merge can add one of them).
pub(crate) fn write_files(repo: &gix::Repository, files: &Files) -> Result<ObjectId, VcsError> {
    #[derive(Default)]
    struct Dir {
        files: BTreeMap<String, (ObjectId, EntryMode)>,
        dirs: BTreeMap<String, Dir>,
    }
    let mut root = Dir::default();
    let mut size = TreeSize::default();
    for (path, entry) in files {
        size.add(path)?;
        let mut parts: Vec<&str> = path.split('/').collect();
        let name = parts.pop().unwrap_or_default().to_string();
        if parts.len() > MAX_DEPTH {
            return Err(too_deep());
        }
        let mut d = &mut root;
        let mut end = 0;
        for p in parts {
            end += p.len() + 1;
            if !d.dirs.contains_key(p) {
                size.add(&path[..end - 1])?;
            }
            d = d.dirs.entry(p.to_string()).or_default();
        }
        d.files.insert(name, *entry);
    }
    fn write_dir(repo: &gix::Repository, d: &Dir) -> Result<ObjectId, VcsError> {
        if let Some(name) = d.files.keys().find(|n| d.dirs.contains_key(*n)) {
            return Err(VcsError::Invalid(format!(
                "{name:?} is a file on one side and a folder on the other; rename one of them"
            )));
        }
        // Git sorts entries by name, comparing a directory as if its name ended in '/'.
        let mut entries: Vec<(Vec<u8>, String, EntryMode, ObjectId)> = Vec::new();
        for (name, (id, mode)) in &d.files {
            entries.push((name.as_bytes().to_vec(), name.clone(), *mode, *id));
        }
        for (name, sub) in &d.dirs {
            let id = write_dir(repo, sub)?;
            let mut key = name.as_bytes().to_vec();
            key.push(b'/');
            entries.push((key, name.clone(), EntryKind::Tree.into(), id));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut data = Vec::new();
        for (_, name, mode, id) in entries {
            data.extend_from_slice(mode.as_bytes(&mut Default::default()));
            data.push(b' ');
            data.extend_from_slice(name.as_bytes());
            data.push(0);
            data.extend_from_slice(id.as_bytes());
        }
        write(repo, Kind::Tree, &data)
    }
    write_dir(repo, &root)
}

/// The id a reference points at (peeled to a commit for tags pointing at commits is up to the
/// caller), `None` if it does not exist.
pub(crate) fn ref_id(repo: &gix::Repository, name: &str) -> Result<Option<ObjectId>, VcsError> {
    match repo.try_find_reference(name).git()? {
        Some(mut r) => Ok(Some(r.peel_to_id().git()?.detach())),
        None => Ok(None),
    }
}

/// The direct target of a reference (a tag object stays a tag object), `None` if missing.
pub(crate) fn ref_target(repo: &gix::Repository, name: &str) -> Result<Option<ObjectId>, VcsError> {
    match repo.try_find_reference(name).git()? {
        Some(r) => Ok(r.target().try_id().map(|id| id.to_owned())),
        None => Ok(None),
    }
}

/// Opens the repository at `path` with a committer identity for the reflog: Git needs one to
/// update references, and a device without `user.name` / `user.email` (a fresh phone, a CI
/// runner) has none. The fallback `Jouleon <jouleon@localhost>` lives only in memory; it is
/// never written to the repository's config, and commits carry the caller's
/// [`crate::Signature`] anyway.
pub(crate) fn open(
    path: &std::path::Path,
) -> Result<gix::Repository, Box<dyn std::error::Error + Send + Sync>> {
    let mut repo = gix::open(path)?;
    ensure_identity(&mut repo);
    Ok(repo)
}

/// [`open`] for a new repository.
pub(crate) fn init(
    path: &std::path::Path,
) -> Result<gix::Repository, Box<dyn std::error::Error + Send + Sync>> {
    let mut repo = gix::init(path)?;
    ensure_identity(&mut repo);
    Ok(repo)
}

fn ensure_identity(repo: &mut gix::Repository) {
    use gix::config::tree::Committer;
    if matches!(repo.committer(), Some(Ok(_))) {
        return;
    }
    let mut cfg = repo.config_snapshot_mut();
    // Both values are valid for their keys, so these cannot fail.
    let _ = cfg.set_value(&Committer::NAME, "Jouleon");
    let _ = cfg.set_value(&Committer::EMAIL, "jouleon@localhost");
    let _ = cfg.commit();
}

/// Sets reference `name` to `id`. `expected`: `None` = any previous value, `Some(None)` = must
/// not exist, `Some(Some(old))` = must currently be `old`.
pub(crate) fn set_ref(
    repo: &gix::Repository,
    name: &str,
    id: ObjectId,
    expected: Option<Option<ObjectId>>,
    log: &str,
) -> Result<(), VcsError> {
    use gix::refs::transaction::PreviousValue;
    use gix::refs::Target;
    let prev = match expected {
        None => PreviousValue::Any,
        Some(None) => PreviousValue::MustNotExist,
        Some(Some(old)) => PreviousValue::MustExistAndMatch(Target::Object(old)),
    };
    repo.reference(name, id, prev, log).git()?;
    Ok(())
}

/// Deletes reference `name` if it exists.
pub(crate) fn delete_ref(repo: &gix::Repository, name: &str) -> Result<(), VcsError> {
    if let Some(r) = repo.try_find_reference(name).git()? {
        r.delete().git()?;
    }
    Ok(())
}

/// Names and direct targets of all references below `prefix` (e.g. `refs/heads/`).
pub(crate) fn refs_with_prefix(
    repo: &gix::Repository,
    prefix: &str,
) -> Result<Vec<(String, ObjectId)>, VcsError> {
    let mut out = Vec::new();
    let platform = repo.references().git()?;
    for r in platform.all().git()? {
        let r = r.map_err(|e| VcsError::Git(e.to_string()))?;
        let name = r.name().as_bstr().to_string();
        if !name.starts_with(prefix) {
            continue;
        }
        if let Some(id) = r.target().try_id() {
            out.push((name, id.to_owned()));
        }
    }
    out.sort();
    Ok(out)
}

/// Whether `ancestor` is reachable from `descendant` (or equal).
pub(crate) fn is_ancestor(
    repo: &gix::Repository,
    ancestor: ObjectId,
    descendant: ObjectId,
) -> Result<bool, VcsError> {
    if ancestor == descendant {
        return Ok(true);
    }
    let mut stack = vec![descendant];
    let mut seen = std::collections::HashSet::new();
    while let Some(c) = stack.pop() {
        if !seen.insert(c) {
            continue;
        }
        if c == ancestor {
            return Ok(true);
        }
        stack.extend(commit(repo, c)?.parents);
    }
    Ok(false)
}

/// The best common ancestor of `a` and `b`, `None` if they share no history.
pub(crate) fn merge_base(
    repo: &gix::Repository,
    a: ObjectId,
    b: ObjectId,
) -> Result<Option<ObjectId>, VcsError> {
    match repo.merge_base(a, b) {
        Ok(id) => Ok(id.map(|i| i.detach())),
        Err(e) => {
            // No common ancestor is not an error for us.
            let text = e.to_string();
            if text.to_lowercase().contains("no merge base") || text.contains("NotFound") {
                Ok(None)
            } else {
                // Fall back to a plain walk (also covers error kinds we do not know).
                let mut ancestors_a = std::collections::HashSet::new();
                let mut stack = vec![a];
                while let Some(c) = stack.pop() {
                    if ancestors_a.insert(c) {
                        stack.extend(commit(repo, c)?.parents);
                    }
                }
                let mut queue = std::collections::VecDeque::from([b]);
                let mut seen = std::collections::HashSet::new();
                while let Some(c) = queue.pop_front() {
                    if !seen.insert(c) {
                        continue;
                    }
                    if ancestors_a.contains(&c) {
                        return Ok(Some(c));
                    }
                    queue.extend(commit(repo, c)?.parents);
                }
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(repo: &gix::Repository, entries: &[(String, ObjectId)]) -> ObjectId {
        let mut data = Vec::new();
        for (name, id) in entries {
            data.extend_from_slice(format!("40000 {name}\0").as_bytes());
            data.extend_from_slice(id.as_bytes());
        }
        write(repo, Kind::Tree, &data).unwrap()
    }

    /// Four small trees that name each other 100 times stand for 10⁸ folders.
    #[test]
    fn a_tree_that_unfolds_without_end_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = init(tmp.path()).unwrap();
        let mut id = tree(&repo, &[]);
        for _ in 0..4 {
            let entries: Vec<_> = (0..100).map(|k| (format!("d{k:02}"), id)).collect();
            id = tree(&repo, &entries);
        }
        let e = files(&repo, id).unwrap_err();
        assert!(e.to_string().contains("too many files"), "{e}");
        let mut closure = std::collections::HashSet::new();
        tree_closure(&repo, id, &mut closure).unwrap();
        assert_eq!(closure.len(), 5);
    }

    /// Nesting that would overflow the stack of a recursive walk.
    #[test]
    fn a_tree_that_is_nested_too_deeply_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = init(tmp.path()).unwrap();
        let mut id = tree(&repo, &[]);
        for _ in 0..5000 {
            id = tree(&repo, &[("d".into(), id)]);
        }
        let e = files(&repo, id).unwrap_err();
        assert!(e.to_string().contains("nested too deeply"), "{e}");
        let mut closure = std::collections::HashSet::new();
        tree_closure(&repo, id, &mut closure).unwrap();
        assert_eq!(closure.len(), 5001);
    }

    /// What `write_files` accepts, `files` reads back; both have the same depth limit.
    #[test]
    fn the_deepest_tree_that_is_written_can_be_read() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = init(tmp.path()).unwrap();
        let blob = write(&repo, Kind::Blob, b"x").unwrap();
        let at = |depth: usize| {
            let path = format!("{}x", "d/".repeat(depth));
            Files::from([(path, (blob, EntryKind::Blob.into()))])
        };
        let deepest = at(MAX_DEPTH);
        let id = write_files(&repo, &deepest).unwrap();
        assert_eq!(files(&repo, id).unwrap(), deepest);
        assert!(write_files(&repo, &at(MAX_DEPTH + 1)).is_err());
    }

    #[test]
    fn the_size_of_a_tree_has_a_limit() {
        let mut size = TreeSize::default();
        for _ in 0..MAX_ENTRIES {
            size.add("x").unwrap();
        }
        assert!(size.add("x").is_err());
        let mut size = TreeSize::default();
        assert!(size.add(&"x".repeat(MAX_PATH_BYTES + 1)).is_err());
    }
}
