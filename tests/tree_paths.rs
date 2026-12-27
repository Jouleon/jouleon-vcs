//! Trees whose entry names do not belong into a working tree are refused before the first file
//! is written: on clone, pull, merge, branch switch and restore. The trees are written as raw
//! objects, because Git's own commands do not create them.

mod common;
use common::*;
use gix::objs::Kind;
use gix::ObjectId;
use jouleon_vcs::{PullOutcome, Resolutions, VcsError, Workspace};
use std::path::{Path, PathBuf};

const TEXT: &[u8] = b"from the remote\n";

fn put(repo: &gix::Repository, kind: Kind, data: &[u8]) -> ObjectId {
    use gix::objs::Write;
    repo.objects.write_buf(kind, data).unwrap()
}

fn entry(mode: &str, name: &str, id: ObjectId) -> Vec<u8> {
    let mut v = format!("{mode} {name}\0").into_bytes();
    v.extend_from_slice(id.as_bytes());
    v
}

/// A tree entry for the file `names.join("/")`, one tree per name but the last; a name is
/// stored as it is, also with a `/` in it.
fn nested(repo: &gix::Repository, names: &[&str]) -> Vec<u8> {
    let (first, rest) = names.split_first().unwrap();
    if rest.is_empty() {
        entry("100644", first, put(repo, Kind::Blob, TEXT))
    } else {
        entry("40000", first, put(repo, Kind::Tree, &nested(repo, rest)))
    }
}

/// Adds a commit with the file `names` on top of `main` of the bare repository `remote` and
/// points `branch` at it.
fn add_commit(remote: &str, branch: &str, names: &[&str]) {
    let repo = gix::open(remote).unwrap();
    let parent = repo
        .find_reference("refs/heads/main")
        .unwrap()
        .peel_to_id()
        .unwrap()
        .detach();
    let parent_tree = repo
        .find_commit(parent)
        .unwrap()
        .tree_id()
        .unwrap()
        .detach();
    let mut tree = nested(&repo, names);
    tree.extend_from_slice(&repo.find_object(parent_tree).unwrap().data);
    let tree = put(&repo, Kind::Tree, &tree);
    let who = "Eve <eve@example.com> 1800000000 +0000";
    let commit = put(
        &repo,
        Kind::Commit,
        format!("tree {tree}\nparent {parent}\nauthor {who}\ncommitter {who}\n\nchange\n")
            .as_bytes(),
    );
    let head = PathBuf::from(remote).join("refs/heads").join(branch);
    std::fs::write(head, format!("{commit}\n")).unwrap();
}

/// A remote with one workspace commit on `main`, and a clone of it in `dir/ws`.
fn remote_and_clone(dir: &Path) -> (String, Workspace) {
    let remote = bare(&dir.join("remote.git"));
    let mut a = Workspace::init(&dir.join("a"), "Team", &ada()).unwrap();
    a.set_remote(&remote).unwrap();
    a.push(None).unwrap();
    let ws = Workspace::clone_from(&remote, &dir.join("ws"), None).unwrap();
    (remote, ws)
}

/// Every file below `dir` with its content.
fn snapshot(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push((p.clone(), std::fs::read(&p).unwrap()));
            }
        }
    }
    out.sort();
    out
}

/// The files outside the object database and the remote's references, which a fetch may write.
fn user_files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut s = snapshot(dir);
    s.retain(|(p, _)| {
        let p = p.to_string_lossy().replace('\\', "/");
        !["/objects/", "/refs/remotes/", "/logs/"]
            .iter()
            .any(|x| p.contains(x))
    });
    s
}

fn refused<T: std::fmt::Debug>(r: Result<T, VcsError>) {
    match r {
        Err(VcsError::Invalid(m)) => assert!(m.contains("not allowed in a workspace"), "{m}"),
        other => panic!("{other:?}"),
    }
}

/// Entry names per case; the last case is an absolute path into the test's folder.
fn cases(dir: &Path) -> Vec<Vec<String>> {
    let abs = dir.join("absolute.txt").display().to_string();
    [
        vec!["../outside.txt"],
        vec!["..", "outside.txt"],
        vec!["projects", "..", "..", "outside.txt"],
        vec![".git", "hooks", "pre-commit"],
        vec![".git", "config"],
        vec![".GIT", "config"],
        vec!["git~1", "config"],
        vec!["projects", ".git", "config"],
        vec![abs.as_str()],
    ]
    .into_iter()
    .map(|c| c.into_iter().map(str::to_string).collect())
    .collect()
}

#[test]
fn clone_refuses_the_commit_and_writes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (remote, _) = remote_and_clone(tmp.path());
    let before = user_files(tmp.path());
    for names in cases(tmp.path()) {
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        add_commit(&remote, "x", &names);
        std::fs::write(Path::new(&remote).join("HEAD"), "ref: refs/heads/x\n").unwrap();
        refused(Workspace::clone_from(
            &remote,
            &tmp.path().join("clone"),
            None,
        ));
        assert!(!tmp.path().join("clone").exists());
        std::fs::remove_file(Path::new(&remote).join("refs/heads/x")).unwrap();
        std::fs::write(Path::new(&remote).join("HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(user_files(tmp.path()), before, "{names:?}");
    }
}

#[test]
fn pull_and_merge_refuse_the_commit_and_change_nothing() {
    for local_commit in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let (remote, mut ws) = remote_and_clone(tmp.path());
        let main = std::fs::read(Path::new(&remote).join("refs/heads/main")).unwrap();
        if local_commit {
            // Both sides have commits: a three-way merge instead of a fast forward.
            write(&ws, "notes.md", "mine");
            ws.commit_all("Notes", &bob()).unwrap().unwrap();
        }
        let head = ws.status().unwrap().head;
        let before = user_files(ws.root());
        for names in cases(tmp.path()) {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            add_commit(&remote, "main", &names);
            refused(ws.pull(None, &bob(), &Resolutions::default()));
            assert_eq!(user_files(ws.root()), before, "{names:?}");
            assert!(!tmp.path().join("outside.txt").exists());
            assert!(!tmp.path().join("absolute.txt").exists());
            let s = ws.status().unwrap();
            assert_eq!((s.head, s.changes), (head.clone(), vec![]));
            std::fs::write(Path::new(&remote).join("refs/heads/main"), &main).unwrap();
        }
        // The workspace still works.
        assert_eq!(
            ws.pull(None, &bob(), &Resolutions::default()).unwrap(),
            PullOutcome::UpToDate
        );
    }
}

#[test]
fn switching_to_such_a_branch_keeps_the_current_one() {
    let tmp = tempfile::tempdir().unwrap();
    let (remote, mut ws) = remote_and_clone(tmp.path());
    add_commit(&remote, "x", &[".git", "hooks", "pre-commit"]);
    ws.fetch(None).unwrap();
    let before = std::fs::read(ws.root().join(".git/config")).unwrap();
    refused(ws.switch_branch("x"));
    assert_eq!(ws.current_branch().unwrap().as_deref(), Some("main"));
    assert!(ws.status().unwrap().changes.is_empty());
    assert!(!ws.root().join(".git/hooks/pre-commit").exists());
    assert_eq!(
        std::fs::read(ws.root().join(".git/config")).unwrap(),
        before
    );
}

#[test]
fn restore_stays_inside_the_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let (remote, ws) = remote_and_clone(tmp.path());
    let outside = tmp.path().join("outside.txt");
    std::fs::write(&outside, "keep").unwrap();
    let absolute = outside.display().to_string();
    for path in ["../outside.txt", absolute.as_str(), ".git/config", ""] {
        refused(ws.restore("HEAD", path, &ada()));
    }
    // Also when the revision has a file of that name.
    add_commit(&remote, "x", &["..", "outside.txt"]);
    ws.fetch(None).unwrap();
    refused(ws.restore("origin/x", "../outside.txt", &ada()));
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
    assert!(ws.root().join(".git/config").is_file());

    // A file that neither side has is an error, not a removal.
    write(&ws, "draft.md", "not committed");
    assert!(matches!(
        ws.restore("HEAD", "draft.md", &ada()),
        Err(VcsError::Invalid(_))
    ));
    assert!(ws.root().join("draft.md").is_file());
}

#[test]
fn a_nested_git_folder_is_not_committed() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = Workspace::init(&tmp.path().join("ws"), "W", &ada()).unwrap();
    write(&ws, "tools/.git/config", "[core]\n");
    write(&ws, "tools/readme.md", "tools");
    ws.commit_all("Tools", &ada()).unwrap().unwrap();
    assert_eq!(
        ws.files_at("HEAD", "tools/").unwrap(),
        ["tools/readme.md".to_string()]
    );
}

/// Versions up to 3.1.2 committed the files of a nested `.git`. The next commit on a device that
/// has the branch removes them, and the branch can be cloned again.
#[test]
fn a_branch_with_a_nested_git_folder_can_be_repaired() {
    let tmp = tempfile::tempdir().unwrap();
    let (remote, mut ws) = remote_and_clone(tmp.path());
    write(&ws, "tools/.git/config", "[core]\n");
    let own = ws.root().join(".git").to_string_lossy().into_owned();
    add_commit(&own, "main", &["tools", ".git", "config"]);
    ws.push(None).unwrap();
    assert!(Workspace::clone_from(&remote, &tmp.path().join("b"), None).is_err());

    ws.commit_all("Repair", &ada()).unwrap().unwrap();
    ws.push(None).unwrap();
    Workspace::clone_from(&remote, &tmp.path().join("c"), None).unwrap();
    assert!(ws.root().join("tools/.git/config").is_file());
}

#[cfg(unix)]
#[test]
fn files_are_not_written_through_a_linked_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let (remote, mut ws) = remote_and_clone(tmp.path());
    let other = tmp.path().join("other");
    std::fs::create_dir(&other).unwrap();
    std::os::unix::fs::symlink(&other, ws.root().join("projects")).unwrap();
    add_commit(&remote, "main", &["projects", "x.md"]);
    let err = ws
        .pull(None, &bob(), &Resolutions::default())
        .unwrap_err()
        .to_string();
    assert!(err.contains("is a link"), "{err}");
    assert!(std::fs::read_dir(&other).unwrap().next().is_none());
}

/// On Linux `\` is an ordinary character of a name; a folder called `..\..` is that folder and
/// not a way up.
#[cfg(unix)]
#[test]
fn a_backslash_in_a_folder_name_is_no_separator() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = Workspace::init(&tmp.path().join("ws"), "W", &ada()).unwrap();
    std::fs::write(tmp.path().join("outside.txt"), "private").unwrap();
    write(&ws, "..\\outside.txt", "mine");
    write(&ws, "..\\d/x.md", "mine");
    ws.commit_all("Odd names", &ada()).unwrap().unwrap();
    assert!(ws.status().unwrap().changes.is_empty());
    let files = ws.files_at("HEAD", "..").unwrap();
    assert_eq!(files, ["..\\d/x.md", "..\\outside.txt"]);
    for f in files {
        assert_eq!(ws.file_at("HEAD", &f).unwrap().as_deref(), Some("mine"));
    }
}
