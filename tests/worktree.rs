//! How the working tree and the commits stay in step: files that become folders, renames that
//! change only upper and lower case, a branch switch that breaks off, links and submodules,
//! reading without writing, and restoring over uncommitted edits (issues #17 to #21 and #26).

mod common;
use common::*;
#[cfg(unix)]
use jouleon_vcs::ChangeStatus;
use jouleon_vcs::{PullOutcome, Resolutions, VcsError, Workspace};
use std::path::{Path, PathBuf};

/// Two clones of one remote; `a` has pushed `files`.
fn pair(dir: &Path, files: &[(&str, &str)]) -> (Workspace, Workspace) {
    let remote = bare(&dir.join("remote.git"));
    let mut a = Workspace::init(&dir.join("a"), "Team", &ada()).unwrap();
    for (path, text) in files {
        write(&a, path, text);
    }
    a.commit_all("Files", &ada()).unwrap();
    a.set_remote(&remote).unwrap();
    a.push(None).unwrap();
    let b = Workspace::clone_from(&remote, &dir.join("b"), None).unwrap();
    (a, b)
}

fn pull(w: &mut Workspace) -> Result<PullOutcome, VcsError> {
    w.pull(None, &bob(), &Resolutions::default())
}

fn push_all(w: &mut Workspace) {
    w.commit_all("Change", &ada()).unwrap().unwrap();
    w.push(None).unwrap();
}

fn read(w: &Workspace, path: &str) -> String {
    std::fs::read_to_string(w.root().join(path)).unwrap()
}

/// The names in a folder as the file system stores them.
fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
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

// ---------------------------------------------------------------------------------------------
// Files that change their place (#19, #20)

#[test]
fn a_file_becomes_a_folder_and_a_file_again() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(tmp.path(), &[("thing", "file")]);
    std::fs::remove_file(a.root().join("thing")).unwrap();
    write(&a, "thing/deep/x.md", "in the folder");
    push_all(&mut a);
    pull(&mut b).unwrap();
    assert_eq!(read(&b, "thing/deep/x.md"), "in the folder");
    assert!(b.status().unwrap().changes.is_empty());

    std::fs::remove_dir_all(a.root().join("thing")).unwrap();
    write(&a, "thing", "file again");
    push_all(&mut a);
    pull(&mut b).unwrap();
    assert_eq!(read(&b, "thing"), "file again");
    assert!(b.status().unwrap().changes.is_empty());
}

/// On Windows and macOS both names are the same file; the test means most there.
#[test]
fn a_rename_that_changes_only_the_case_keeps_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(
        tmp.path(),
        &[("projects/Buck.md", "text"), ("Doc/a.md", "a")],
    );
    std::fs::rename(
        a.root().join("projects/Buck.md"),
        a.root().join("projects/buck.md"),
    )
    .unwrap();
    std::fs::rename(a.root().join("Doc"), a.root().join("doc")).unwrap();
    push_all(&mut a);
    pull(&mut b).unwrap();
    assert_eq!(names(&b.root().join("projects")), ["buck.md"]);
    assert_eq!(read(&b, "projects/buck.md"), "text");
    assert!(names(b.root()).contains(&"doc".to_string()));
    assert_eq!(read(&b, "doc/a.md"), "a");
    assert!(b.status().unwrap().changes.is_empty());
}

/// An ignored file is no uncommitted change, but it is the user's: it is named, and the pull
/// changes nothing.
#[test]
fn an_ignored_file_in_the_way_stops_the_pull_before_the_first_change() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(tmp.path(), &[("a.md", "old"), ("thing", "file")]);
    write(&a, "a.md", "new");
    std::fs::remove_file(a.root().join("thing")).unwrap();
    write(&a, "notes/x.md", "x");
    push_all(&mut a);

    write(&b, "notes.tmp", "keep");
    std::fs::rename(b.root().join("notes.tmp"), b.root().join("notes")).unwrap();
    std::fs::write(b.root().join(".git/info/exclude"), "notes\n").unwrap();
    assert!(b.status().unwrap().changes.is_empty());
    let head = b.status().unwrap().head;
    let e = pull(&mut b).unwrap_err().to_string();
    assert!(e.contains("\"notes\" is in the way"), "{e}");
    assert_eq!(read(&b, "notes"), "keep");
    assert_eq!(read(&b, "a.md"), "old");
    assert_eq!(read(&b, "thing"), "file");
    assert_eq!(b.status().unwrap().head, head);

    std::fs::remove_file(b.root().join("notes")).unwrap();
    pull(&mut b).unwrap();
    assert_eq!(read(&b, "notes/x.md"), "x");
}

/// Here a file, there a folder of the same name: Git cannot store both.
#[test]
fn a_file_and_a_folder_of_one_name_do_not_merge() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(tmp.path(), &[]);
    write(&a, "thing/x.md", "x");
    push_all(&mut a);
    write(&b, "thing", "file");
    let head = b.commit_all("File", &bob()).unwrap();
    let e = pull(&mut b).unwrap_err().to_string();
    assert!(e.contains("a file on one side and a folder"), "{e}");
    assert_eq!(b.status().unwrap().head, head);
    assert_eq!(read(&b, "thing"), "file");
    assert!(b.status().unwrap().changes.is_empty());
}

// ---------------------------------------------------------------------------------------------
// Branch switch (#21)

/// The file of a loose object.
fn object_file(w: &Workspace, text: &str) -> PathBuf {
    let id = gix::objs::compute_hash(
        gix::hash::Kind::Sha1,
        gix::objs::Kind::Blob,
        text.as_bytes(),
    )
    .unwrap()
    .to_string();
    w.root().join(".git/objects").join(&id[..2]).join(&id[2..])
}

/// The second of three files cannot be written (its object is missing).
#[test]
fn a_switch_that_breaks_off_leaves_branch_and_files() {
    let tmp = tempfile::tempdir().unwrap();
    let mut w = Workspace::init(&tmp.path().join("w"), "W", &ada()).unwrap();
    write(&w, "a.md", "main a");
    write(&w, "gone.md", "only on main");
    write(&w, "m.md", "main m");
    w.commit_all("Main", &ada()).unwrap().unwrap();
    w.create_branch("other").unwrap();
    w.switch_branch("other").unwrap();
    write(&w, "a.md", "other a");
    write(&w, "b.md", "only on other");
    write(&w, "m.md", "other m");
    std::fs::remove_file(w.root().join("gone.md")).unwrap();
    w.commit_all("Other", &ada()).unwrap().unwrap();
    w.switch_branch("main").unwrap();
    let before: Vec<_> = names(w.root());

    let object = object_file(&w, "other m");
    let data = std::fs::read(&object).unwrap();
    std::fs::remove_file(&object).unwrap();
    assert!(w.switch_branch("other").is_err());
    assert_eq!(w.current_branch().unwrap().as_deref(), Some("main"));
    assert_eq!(names(w.root()), before);
    assert_eq!(read(&w, "a.md"), "main a");
    assert_eq!(read(&w, "gone.md"), "only on main");
    assert!(w.status().unwrap().changes.is_empty());

    std::fs::write(&object, data).unwrap();
    w.switch_branch("other").unwrap();
    assert_eq!(w.current_branch().unwrap().as_deref(), Some("other"));
    assert_eq!(read(&w, "m.md"), "other m");
    assert!(w.status().unwrap().changes.is_empty());
}

// ---------------------------------------------------------------------------------------------
// Reading writes nothing (#26)

#[test]
fn status_and_diff_write_nothing_into_the_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Workspace::init(&tmp.path().join("w"), "W", &ada()).unwrap();
    write(&w, PROJECT, &project(|_| {}));
    w.commit_all("Buck", &ada()).unwrap().unwrap();
    w.create_tag("v1", "First", &ada()).unwrap();
    write(&w, PROJECT, &project(set_op("f_sw", 250e3)));
    write(&w, "big.bin", &"x".repeat(1 << 20));
    let before = snapshot(&w.root().join(".git"));

    let s = w.status().unwrap();
    assert_eq!(s.changes.len(), 2);
    let d = w.diff("v1", None, None).unwrap();
    assert_eq!(d.len(), 2);
    // The content of the working tree is compared all the same.
    let buck = d.iter().find(|f| f.path == PROJECT).unwrap();
    assert_eq!(buck.changes.len(), 1, "{:?}", buck.changes);
    assert!(snapshot(&w.root().join(".git")) == before);

    // A commit stores what it needs.
    w.commit_all("Change", &ada()).unwrap().unwrap();
    assert_eq!(
        w.file_at("HEAD", "big.bin").unwrap().map(|t| t.len()),
        Some(1 << 20)
    );
    if has_git() {
        git(w.root(), &["fsck", "--strict", "--no-dangling"]);
        assert_eq!(git(w.root(), &["status", "--porcelain"]), "");
    }
}

// ---------------------------------------------------------------------------------------------
// Links and submodules (#17)

#[cfg(unix)]
const SUB: &str = "1111111111111111111111111111111111111111";

/// `ls-tree` lines of HEAD for the link and the submodule.
#[cfg(unix)]
fn special(w: &Workspace) -> String {
    git(w.root(), &["ls-tree", "HEAD", "link.md", "sub"])
}

/// A workspace with a tracked link and a submodule, both also on disk, made with Git.
#[cfg(unix)]
fn with_link_and_submodule(dir: &Path) -> (Workspace, Workspace) {
    let (mut a, b) = pair(dir, &[("notes.md", "notes")]);
    let root = a.root().to_path_buf();
    std::os::unix::fs::symlink("notes.md", root.join("link.md")).unwrap();
    git(&root, &["add", "link.md"]);
    let info = format!("160000,{SUB},sub");
    git(&root, &["update-index", "--add", "--cacheinfo", &info]);
    let id = ["-c", "user.name=C", "-c", "user.email=c@example.com"];
    git(
        &root,
        &[&id[..], &["commit", "-q", "-m", "special"]].concat(),
    );
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::write(root.join("sub/.git"), "gitdir: ../.git/modules/sub\n").unwrap();
    std::fs::write(root.join("sub/main.c"), "int x;").unwrap();
    a.push(None).unwrap();
    (a, b)
}

#[cfg(unix)]
#[test]
fn links_and_submodules_survive_a_commit() {
    if !has_git() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b) = with_link_and_submodule(tmp.path());
    let before = special(&a);
    assert!(before.contains("120000 blob") && before.contains("160000 commit"));
    assert_eq!(a.status().unwrap().changes, []);
    assert!(a.commit_all("Nothing", &ada()).unwrap().is_none());

    write(&a, "notes.md", "changed");
    a.commit_all("Notes", &ada()).unwrap().unwrap();
    assert_eq!(special(&a), before);
    a.push(None).unwrap();
    assert!(a.root().join("link.md").is_symlink());
    assert!(a.root().join("sub/main.c").is_file());

    // The other device: pull, own commit, and a new clone.
    pull(&mut b).unwrap();
    let url = b.remote_url().unwrap().unwrap();
    let mut c = Workspace::clone_from(&url, &tmp.path().join("c"), None).unwrap();
    for w in [&mut b, &mut c] {
        assert_eq!(w.status().unwrap().changes, []);
        // Not filled, as in Git; its folder may be missing.
        assert_eq!(names(&w.root().join("sub")), Vec::<String>::new());
        std::fs::remove_dir(w.root().join("sub")).unwrap();
        assert_eq!(w.status().unwrap().changes, []);
    }
    write(&b, "b.md", "b");
    push_all(&mut b);
    assert_eq!(special(&b), before);
    pull(&mut a).unwrap();
    assert!(a.root().join("link.md").is_symlink());
    assert!(a.root().join("sub/main.c").is_file());
    git(a.root(), &["fsck", "--strict", "--no-dangling"]);

    // History and comparison do not look for the commit of the submodule here.
    for commit in a.log(None, 10).unwrap() {
        a.changes(&commit.id).unwrap();
    }
    assert_eq!(a.file_at("HEAD", "sub").unwrap(), None);
    assert!(a.restore("HEAD", "sub", &ada()).is_err());
}

#[cfg(unix)]
#[test]
fn a_removed_or_replaced_link_is_a_change() {
    if !has_git() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (a, _) = with_link_and_submodule(tmp.path());
    std::fs::remove_file(a.root().join("link.md")).unwrap();
    let s = a.status().unwrap().changes;
    assert_eq!(s.len(), 1);
    assert_eq!(
        (s[0].path.as_str(), s[0].status),
        ("link.md", ChangeStatus::Deleted)
    );
    // A file in its place is committed as a file, not as a link to its text.
    write(&a, "link.md", "own text");
    a.commit_all("File", &ada()).unwrap().unwrap();
    assert!(special(&a).contains("100644 blob"), "{}", special(&a));
    assert!(special(&a).contains("160000 commit"));
}

/// A clone inside the workspace that is not a submodule: its files belong to that repository.
#[test]
fn a_repository_in_the_workspace_is_left_out() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Workspace::init(&tmp.path().join("w"), "W", &ada()).unwrap();
    Workspace::init(&w.root().join("other"), "Other", &ada()).unwrap();
    write(&w, "other/notes.md", "not ours");
    assert_eq!(w.status().unwrap().changes, []);
}

/// Files that `status` does not show are the user's all the same: a pull names them.
#[test]
fn a_pull_does_not_write_into_another_repository_or_over_an_ignored_file() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(tmp.path(), &[("a.md", "a")]);
    Workspace::init(&b.root().join("lib"), "Own", &bob()).unwrap();
    write(&b, "lib/README.md", "my local work");
    std::fs::write(b.root().join(".git/info/exclude"), "local.md\n").unwrap();
    write(&b, "local.md", "mine");
    assert_eq!(b.status().unwrap().changes, []);
    let head = b.status().unwrap().head;
    let refused = |b: &mut Workspace, what: &str| {
        let e = pull(b).unwrap_err().to_string();
        assert!(e.contains(&format!("{what:?} is in the way")), "{e}");
        assert_eq!(read(b, "lib/README.md"), "my local work");
        assert_eq!(read(b, "local.md"), "mine");
        assert_eq!(read(b, "a.md"), "a");
        assert_eq!(b.status().unwrap().head, head);
        assert_eq!(b.status().unwrap().changes, []);
    };

    write(&a, "a.md", "new");
    write(&a, "local.md", "theirs");
    push_all(&mut a);
    refused(&mut b, "local.md");

    std::fs::remove_file(a.root().join("local.md")).unwrap();
    write(&a, "lib/new.md", "theirs");
    push_all(&mut a);
    refused(&mut b, "lib");

    std::fs::remove_dir_all(b.root().join("lib")).unwrap();
    pull(&mut b).unwrap();
    assert_eq!(read(&b, "lib/new.md"), "theirs");
    // The same content is no loss.
    write(&b, "local.md", "same");
    write(&a, "local.md", "same");
    push_all(&mut a);
    pull(&mut b).unwrap();
    assert_eq!(b.status().unwrap().changes, []);
}

#[cfg(unix)]
#[test]
fn a_filled_submodule_is_not_overwritten_and_an_empty_one_makes_place() {
    if !has_git() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b) = with_link_and_submodule(tmp.path());
    pull(&mut b).unwrap();
    // `b` (not filled) replaces the submodule by a file, then by a folder.
    std::fs::remove_dir(b.root().join("sub")).unwrap();
    write(&b, "sub", "file");
    push_all(&mut b);
    let e = pull(&mut a).unwrap_err().to_string();
    assert!(e.contains("is in the way"), "{e}");
    std::fs::remove_file(b.root().join("sub")).unwrap();
    write(&b, "sub/main.c", "theirs");
    push_all(&mut b);
    let e = pull(&mut a).unwrap_err().to_string();
    assert!(e.contains("is in the way"), "{e}");
    assert_eq!(read(&a, "sub/main.c"), "int x;");
    assert_eq!(a.status().unwrap().changes, []);

    // Another device goes through all of it with an empty folder.
    let url = b.remote_url().unwrap().unwrap();
    let mut c = Workspace::clone_from(&url, &tmp.path().join("c"), None).unwrap();
    c.create_branch("folder").unwrap();
    let log = c.log(None, 10).unwrap();
    // Newest first: folder, file, submodule.
    for (name, k) in [("file", 1), ("submodule", 2)] {
        git(c.root(), &["branch", name, &log[k].id]);
    }
    for name in ["file", "submodule", "folder", "submodule", "file", "folder"] {
        c.switch_branch(name).unwrap();
        assert_eq!(c.status().unwrap().changes, [], "{name}");
        let sub = c.root().join("sub");
        match name {
            "file" => assert_eq!(read(&c, "sub"), "file"),
            "folder" => assert_eq!(read(&c, "sub/main.c"), "theirs"),
            _ => assert_eq!(names(&sub), Vec::<String>::new()),
        }
    }
}

/// Git does not know empty folders, so nobody could commit one that is in the way.
#[test]
fn empty_folders_make_place_for_a_file() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b) = pair(tmp.path(), &[("a.md", "a")]);
    std::fs::create_dir_all(b.root().join("docs/empty/deep")).unwrap();
    write(&a, "docs", "a file");
    push_all(&mut a);
    pull(&mut b).unwrap();
    assert_eq!(read(&b, "docs"), "a file");
}

/// HEAD cannot be written: the files go back, so that the next commit does not mix branches.
#[cfg(unix)]
#[test]
fn a_switch_whose_head_cannot_be_written_takes_the_files_back() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let mut w = Workspace::init(&tmp.path().join("w"), "W", &ada()).unwrap();
    write(&w, "a.md", "main");
    w.commit_all("Main", &ada()).unwrap().unwrap();
    w.create_branch("other").unwrap();
    w.switch_branch("other").unwrap();
    write(&w, "a.md", "other");
    w.commit_all("Other", &ada()).unwrap().unwrap();
    w.switch_branch("main").unwrap();
    let head = w.root().join(".git/HEAD");
    let mode = |m| std::fs::set_permissions(&head, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o444);
    // The superuser may write it all the same.
    if std::fs::OpenOptions::new().write(true).open(&head).is_err() {
        assert!(w.switch_branch("other").is_err());
        assert_eq!(read(&w, "a.md"), "main");
        assert_eq!(w.status().unwrap().changes, []);
    }
    mode(0o644);
}

// ---------------------------------------------------------------------------------------------
// Restore (#18)

#[test]
fn restore_does_not_overwrite_uncommitted_edits() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Workspace::init(&tmp.path().join("w"), "W", &ada()).unwrap();
    write(&w, "notes.md", "one");
    let first = w.commit_all("One", &ada()).unwrap().unwrap();
    write(&w, "notes.md", "two");
    write(&w, "late.md", "late");
    let second = w.commit_all("Two", &ada()).unwrap().unwrap();
    let refused = |rev: &str, path: &str| match w.restore(rev, path, &ada()) {
        Err(VcsError::UncommittedChanges(files)) => assert_eq!(files, [path.to_string()]),
        other => panic!("{other:?}"),
    };

    write(&w, "notes.md", "edited");
    refused("HEAD", "notes.md");
    refused(&first, "notes.md");
    assert_eq!(read(&w, "notes.md"), "edited");
    // `late.md` is not in the first commit: restoring would remove it.
    write(&w, "late.md", "edited");
    refused(&first, "late.md");
    assert_eq!(read(&w, "late.md"), "edited");
    assert_eq!(w.status().unwrap().head.as_ref(), Some(&second));

    // An edit in another file is not touched and does not block.
    w.discard_changes(Some(&["notes.md".into()])).unwrap();
    assert!(w.restore(&first, "notes.md", &ada()).unwrap().is_some());
    assert_eq!(read(&w, "notes.md"), "one");
    assert_eq!(read(&w, "late.md"), "edited");

    // Nothing is lost: the file is missing, or already has the restored content.
    std::fs::remove_file(w.root().join("notes.md")).unwrap();
    assert!(w.restore("HEAD", "notes.md", &ada()).unwrap().is_none());
    assert_eq!(read(&w, "notes.md"), "one");
    write(&w, "notes.md", "two");
    assert!(w.restore(&second, "notes.md", &ada()).unwrap().is_some());
    assert_eq!(read(&w, "notes.md"), "two");
}
