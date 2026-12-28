//! Workspace operations against a local bare repository (Git support G3, jouleon/jouleon#354):
//! init, commit, push, clone, offline edits on two devices merged by meaning, conflicts and
//! their resolution, branches, tags, history, restore, and interoperability with command-line
//! Git where it is installed.

mod common;
use common::*;
use jouleon_library::merge::Side;
use jouleon_vcs::{
    ChangeStatus, FileChoice, PullOutcome, PushOutcome, Resolutions, VcsError, Workspace,
};
use serde_json::json;

/// Workspace A with the project committed and pushed to a new bare remote, and a clone B.
fn two_devices(tmp: &tempfile::TempDir) -> (Workspace, Workspace, String) {
    let remote = bare(&tmp.path().join("remote.git"));
    let mut a = Workspace::init(&tmp.path().join("a"), "Team", &ada()).unwrap();
    write(&a, PROJECT, &project(|_| {}));
    a.commit_all("Add buck", &ada()).unwrap().unwrap();
    a.set_remote(&remote).unwrap();
    assert!(matches!(a.push(None).unwrap(), PushOutcome::Pushed { .. }));
    let b = Workspace::clone_from(&remote, &tmp.path().join("b"), None).unwrap();
    (a, b, remote)
}

#[test]
fn init_creates_a_clean_workspace_with_one_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Workspace::init(&tmp.path().join("ws"), "My projects", &ada()).unwrap();
    let s = w.status().unwrap();
    assert_eq!(s.branch.as_deref(), Some("main"));
    assert!(s.changes.is_empty(), "{:?}", s.changes);
    assert_eq!(w.manifest().unwrap().name, "My projects");
    let log = w.log(None, 10).unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].summary, "Create workspace My projects");
    assert_eq!(log[0].author, "Ada");
    for f in [".gitignore", ".gitattributes", "jouleon-workspace.json"] {
        assert!(w.root().join(f).is_file(), "{f}");
    }
    // A second init in the same folder is refused; a folder without manifest is no workspace.
    assert!(Workspace::init(w.root(), "x", &ada()).is_err());
    assert!(matches!(
        Workspace::open(tmp.path()),
        Err(VcsError::NotAWorkspace(_))
    ));
}

#[test]
fn status_and_commit_follow_the_working_tree_and_gitignore() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Workspace::init(&tmp.path().join("ws"), "W", &ada()).unwrap();
    write(&w, PROJECT, &project(|_| {}));
    write(&w, ".jouleon-cache/results.json", "{}");
    write(&w, "notes.tmp", "x");
    let s = w.status().unwrap();
    let paths: Vec<_> = s
        .changes
        .iter()
        .map(|c| (c.path.as_str(), c.status))
        .collect();
    assert_eq!(paths, [(PROJECT, ChangeStatus::Added)]);
    assert!(w.commit_all("Add", &ada()).unwrap().is_some());
    assert!(w.commit_all("Nothing", &ada()).unwrap().is_none());
    std::fs::remove_file(w.root().join(PROJECT)).unwrap();
    let s = w.status().unwrap();
    assert_eq!(s.changes[0].status, ChangeStatus::Deleted);
}

#[test]
fn offline_edits_on_two_devices_merge_by_meaning_and_end_equal() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b, _) = two_devices(&tmp);
    // Offline: A changes f_sw, B changes v_in (the same file, different values).
    write(&a, PROJECT, &project(set_op("f_sw", 250e3)));
    a.commit_all("f_sw 250 kHz", &ada()).unwrap();
    write(&b, PROJECT, &project(set_op("v_in", 60.0)));
    b.commit_all("v_in 60 V", &bob()).unwrap();
    // A syncs first, then B pulls (merge) and pushes, then A pulls (fast forward).
    a.push(None).unwrap();
    assert!(matches!(b.push(None), Err(VcsError::NotFastForward { .. })));
    assert!(matches!(
        b.pull(None, &bob(), &Resolutions::default()).unwrap(),
        PullOutcome::Merged { .. }
    ));
    b.push(None).unwrap();
    assert!(matches!(
        a.pull(None, &ada(), &Resolutions::default()).unwrap(),
        PullOutcome::FastForward { .. }
    ));
    let fa = std::fs::read_to_string(a.root().join(PROJECT)).unwrap();
    let fb = std::fs::read_to_string(b.root().join(PROJECT)).unwrap();
    assert_eq!(fa, fb);
    assert_eq!(
        fa,
        project(|v| {
            v["study"]["operating_point"]["f_sw"] = json!(250e3);
            v["study"]["operating_point"]["v_in"] = json!(60.0);
        })
    );
    for w in [&a, &b] {
        let s = w.status().unwrap();
        assert!(s.changes.is_empty());
        assert_eq!((s.ahead, s.behind), (0, 0));
    }
    // The merge commit has two parents and both edits are in the history.
    let log = a.log(Some(PROJECT), 10).unwrap();
    let summaries: Vec<_> = log.iter().map(|c| c.summary.as_str()).collect();
    assert!(
        summaries.contains(&"f_sw 250 kHz") && summaries.contains(&"v_in 60 V"),
        "{summaries:?}"
    );
    assert_eq!(a.log(None, 1).unwrap()[0].parents.len(), 2);
}

#[test]
fn the_same_parameter_changed_on_both_devices_asks_and_merges_after_the_choice() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b, _) = two_devices(&tmp);
    write(&a, PROJECT, &project(set_op("f_sw", 250e3)));
    a.commit_all("A", &ada()).unwrap();
    a.push(None).unwrap();
    write(&b, PROJECT, &project(set_op("f_sw", 300e3)));
    b.commit_all("B", &bob()).unwrap();
    let before = b.status().unwrap().head;
    let PullOutcome::Conflicts(files) = b.pull(None, &bob(), &Resolutions::default()).unwrap()
    else {
        panic!("expected a conflict")
    };
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, PROJECT);
    let c = &files[0].values[0];
    assert_eq!(c.path, "study.operating_point.f_sw");
    assert_eq!(
        (c.ours.as_deref(), c.theirs.as_deref()),
        (Some("300 kHz"), Some("250 kHz"))
    );
    // Nothing changed while the question is open.
    assert_eq!(b.status().unwrap().head, before);
    assert_eq!(
        read_project(&b)["study"]["operating_point"]["f_sw"],
        json!(300e3)
    );
    // The user takes theirs.
    let mut res = Resolutions::default();
    res.values
        .entry(PROJECT.into())
        .or_default()
        .insert(c.path.clone(), Side::Theirs);
    assert!(matches!(
        b.pull(None, &bob(), &res).unwrap(),
        PullOutcome::Merged { .. }
    ));
    assert_eq!(
        read_project(&b)["study"]["operating_point"]["f_sw"],
        json!(250e3)
    );
}

#[test]
fn both_as_copies_keeps_mine_and_adds_theirs() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b, _) = two_devices(&tmp);
    write(&a, PROJECT, &project(set_op("f_sw", 250e3)));
    a.commit_all("A", &ada()).unwrap();
    a.push(None).unwrap();
    write(&b, PROJECT, &project(set_op("f_sw", 300e3)));
    b.commit_all("B", &bob()).unwrap();
    let mut res = Resolutions::default();
    res.files.insert(PROJECT.into(), FileChoice::Both);
    assert!(matches!(
        b.pull(None, &bob(), &res).unwrap(),
        PullOutcome::Merged { .. }
    ));
    assert_eq!(
        read_project(&b)["study"]["operating_point"]["f_sw"],
        json!(300e3)
    );
    let copy: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(b.root().join("projects/buck-theirs.jouleon")).unwrap(),
    )
    .unwrap();
    assert_eq!(copy["study"]["operating_point"]["f_sw"], json!(250e3));
    assert_eq!(copy["name"], json!("Buck 48 V to 12 V (theirs)"));
}

#[test]
fn library_parts_merge_per_file() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b, _) = two_devices(&tmp);
    let lib = jouleon_library::Library {
        parts: jouleon_library::builtin(),
        igbts: vec![],
    };
    let files = jouleon_library::library_record_files(&lib).unwrap();
    // A adds the first record, B the second: different files, no conflict.
    let (n0, j0) = &files[0];
    let (n1, j1) = &files[1];
    write(&a, &format!("library/parts/{n0}"), j0);
    a.commit_all("part 0", &ada()).unwrap();
    a.push(None).unwrap();
    write(&b, &format!("library/parts/{n1}"), j1);
    b.commit_all("part 1", &bob()).unwrap();
    assert!(matches!(
        b.pull(None, &bob(), &Resolutions::default()).unwrap(),
        PullOutcome::Merged { .. }
    ));
    assert!(b.root().join("library/parts").join(n0).is_file());
    assert!(b.root().join("library/parts").join(n1).is_file());
}

#[test]
fn removed_on_one_device_changed_on_the_other_is_a_file_conflict() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b, _) = two_devices(&tmp);
    std::fs::remove_file(a.root().join(PROJECT)).unwrap();
    a.commit_all("remove", &ada()).unwrap();
    a.push(None).unwrap();
    write(&b, PROJECT, &project(set_op("i_out", 25.0)));
    b.commit_all("i_out", &bob()).unwrap();
    let PullOutcome::Conflicts(files) = b.pull(None, &bob(), &Resolutions::default()).unwrap()
    else {
        panic!()
    };
    assert!(files[0].removed_there && files[0].values.is_empty());
    let mut res = Resolutions::default();
    res.files.insert(PROJECT.into(), FileChoice::Ours);
    b.pull(None, &bob(), &res).unwrap();
    assert!(b.root().join(PROJECT).is_file());
}

#[test]
fn pull_needs_a_clean_working_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let (_a, mut b, _) = two_devices(&tmp);
    write(&b, PROJECT, &project(set_op("i_out", 25.0)));
    assert!(matches!(
        b.pull(None, &bob(), &Resolutions::default()),
        Err(VcsError::UncommittedChanges(_))
    ));
}

/// A pull that breaks off while it writes the files (here: a repository of its own is in the way,
/// which `status` does not show; an empty folder would be removed) leaves the branch where it was, so nothing that was pulled is undone by the
/// next commit.
#[test]
fn an_interrupted_pull_never_undoes_the_remote_change() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b, _) = two_devices(&tmp);
    let new = "projects/zz.jouleon";
    write(&a, PROJECT, &project(|p| p["name"] = json!("Renamed by A")));
    write(&a, new, &project(|_| {}));
    a.commit_all("Rename and add", &ada()).unwrap().unwrap();
    a.push(None).unwrap();

    let before = b.status().unwrap().head;
    let blocker = b.root().join(new);
    Workspace::init(&blocker, "Own", &bob()).unwrap();
    assert!(b.pull(None, &bob(), &Resolutions::default()).is_err());
    assert_eq!(b.status().unwrap().head, before, "the branch did not move");

    // The next automatic sync: commit what is there, pull, push. A's change survives.
    std::fs::remove_dir_all(&blocker).unwrap();
    b.commit_all("Auto", &bob()).unwrap();
    b.pull(None, &bob(), &Resolutions::default()).unwrap();
    b.push(None).unwrap();
    a.pull(None, &ada(), &Resolutions::default()).unwrap();
    for w in [&a, &b] {
        assert_eq!(read_project(w)["name"], "Renamed by A");
        assert!(w.root().join(new).is_file());
    }
}

#[test]
fn tags_mark_versions_and_compare_shows_exactly_the_changed_parameters() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b, _) = two_devices(&tmp);
    a.create_tag("project/buck/v1.0.0", "First release", &ada())
        .unwrap();
    write(
        &a,
        PROJECT,
        &project(|v| {
            v["study"]["operating_point"]["f_sw"] = json!(250e3);
            v["thermal"]["t_ambient"] = json!(55.0);
        }),
    );
    a.commit_all("Faster", &ada()).unwrap();
    a.create_tag("project/buck/v1.1.0", "Faster switching", &ada())
        .unwrap();
    assert!(a
        .create_tag("project/buck/v1.1.0", "again", &ada())
        .is_err());
    let tags = a.tags().unwrap();
    let names: Vec<_> = tags.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names.len(), 2);
    assert!(names.contains(&"project/buck/v1.0.0"));
    assert_eq!(
        tags.iter()
            .find(|t| t.name.ends_with("1.1.0"))
            .unwrap()
            .message,
        "Faster switching"
    );
    let diff = a
        .diff("project/buck/v1.0.0", Some("project/buck/v1.1.0"), None)
        .unwrap();
    assert_eq!(diff.len(), 1);
    let text: Vec<String> = diff[0].changes.iter().map(ToString::to_string).collect();
    assert_eq!(
        text,
        [
            "study.operating_point.f_sw: 200 kHz → 250 kHz",
            "thermal.t_ambient: 40 °C → 55 °C"
        ]
    );
    // The old version opens read-only from the tag.
    let old = a.file_at("project/buck/v1.0.0", PROJECT).unwrap().unwrap();
    assert_eq!(old, project(|_| {}));
    // Tags travel to the remote and to other clones.
    a.push_tag("project/buck/v1.0.0", None).unwrap();
    a.push_tag("project/buck/v1.0.0", None).unwrap(); // idempotent
    b.fetch(None).unwrap();
    let b = Workspace::open(b.root()).unwrap();
    assert!(b
        .tags()
        .unwrap()
        .iter()
        .any(|t| t.name == "project/buck/v1.0.0"));
    let remote_tags = Workspace::remote_tags(&a.remote_url().unwrap().unwrap(), None).unwrap();
    assert_eq!(remote_tags.len(), 1);
}

#[test]
fn branch_change_merge_and_history_with_both_commits() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, _b, _) = two_devices(&tmp);
    a.create_branch("faster").unwrap();
    a.switch_branch("faster").unwrap();
    assert_eq!(a.current_branch().unwrap().as_deref(), Some("faster"));
    write(&a, PROJECT, &project(set_op("f_sw", 400e3)));
    a.commit_all("f_sw 400 kHz on a branch", &ada()).unwrap();
    a.switch_branch("main").unwrap();
    // Switching put the main version back into the working tree.
    assert_eq!(
        read_project(&a)["study"]["operating_point"]["f_sw"],
        json!(200e3)
    );
    write(&a, PROJECT, &project(set_op("i_out", 30.0)));
    a.commit_all("i_out 30 A on main", &ada()).unwrap();
    assert!(matches!(
        a.merge_branch("faster", &ada(), &Resolutions::default())
            .unwrap(),
        PullOutcome::Merged { .. }
    ));
    let v = read_project(&a);
    assert_eq!(v["study"]["operating_point"]["f_sw"], json!(400e3));
    assert_eq!(v["study"]["operating_point"]["i_out"], json!(30.0));
    let log: Vec<_> = a
        .log(None, 10)
        .unwrap()
        .into_iter()
        .map(|c| c.summary)
        .collect();
    assert!(log.contains(&"f_sw 400 kHz on a branch".to_string()));
    assert!(log.contains(&"i_out 30 A on main".to_string()));
    // Readable changes of the branch commit.
    let id = a
        .log(Some(PROJECT), 10)
        .unwrap()
        .into_iter()
        .find(|c| c.summary.contains("branch"))
        .unwrap()
        .id;
    let ch = a.changes(&id).unwrap();
    assert_eq!(
        ch.files[0].changes[0].to_string(),
        "study.operating_point.f_sw: 200 kHz → 400 kHz"
    );
    let names: Vec<_> = a
        .branches()
        .unwrap()
        .into_iter()
        .map(|b| (b.name, b.current))
        .collect();
    assert_eq!(
        names,
        [("faster".to_string(), false), ("main".to_string(), true)]
    );
    assert!(a.delete_branch("main").is_err());
    a.delete_branch("faster").unwrap();
    // Pushing a new branch and the PR link of a hosted remote.
    a.create_branch("review").unwrap();
    a.switch_branch("review").unwrap();
    assert!(matches!(a.push(None).unwrap(), PushOutcome::Pushed { .. }));
    assert_eq!(a.pull_request_url("review", "main").unwrap(), None); // local remote
}

#[test]
fn restore_is_a_new_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, _b, _) = two_devices(&tmp);
    let first = a.log(None, 1).unwrap()[0].id.clone();
    write(&a, PROJECT, &project(set_op("f_sw", 250e3)));
    a.commit_all("change", &ada()).unwrap();
    let id = a.restore(&first, PROJECT, &ada()).unwrap().unwrap();
    assert_eq!(
        read_project(&a)["study"]["operating_point"]["f_sw"],
        json!(200e3)
    );
    let log = a.log(None, 10).unwrap();
    assert_eq!(log[0].id, id);
    assert!(log[0]
        .summary
        .starts_with("Restore projects/buck.jouleon from"));
    assert_eq!(log.len(), 4);
    assert!(a.restore(&first, PROJECT, &ada()).unwrap().is_none());
}

#[test]
fn command_line_git_sees_a_valid_clean_repository() {
    if !has_git() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let (mut a, mut b, remote) = two_devices(&tmp);
    write(&a, PROJECT, &project(set_op("f_sw", 250e3)));
    a.commit_all("A", &ada()).unwrap();
    a.push(None).unwrap();
    write(&b, PROJECT, &project(set_op("v_in", 60.0)));
    b.commit_all("B", &bob()).unwrap();
    b.pull(None, &bob(), &Resolutions::default()).unwrap();
    b.push(None).unwrap();
    b.create_tag("v1", "release", &bob()).unwrap();
    b.push_tag("v1", None).unwrap();
    for dir in [a.root(), b.root(), std::path::Path::new(&remote)] {
        git(dir, &["fsck", "--strict", "--no-dangling"]);
    }
    assert_eq!(git(b.root(), &["status", "--porcelain"]), "");
    // Create workspace, add buck, A, B, merge.
    assert_eq!(git(b.root(), &["rev-list", "--count", "HEAD"]), "5\n");
    // A clone made by command-line Git opens as a workspace with the same files.
    let c = tmp.path().join("c");
    git(tmp.path(), &["clone", "-q", &remote, c.to_str().unwrap()]);
    let wc = Workspace::open(&c).unwrap();
    assert_eq!(read_project(&wc), read_project(&b));
    assert!(git(&c, &["tag"]).contains("v1"));
    // And a commit made by command-line Git is pulled by the workspace.
    std::fs::write(c.join("README.md"), "notes\n").unwrap();
    git(&c, &["add", "README.md"]);
    git(
        &c,
        &[
            "-c",
            "user.name=C",
            "-c",
            "user.email=c@example.com",
            "commit",
            "-q",
            "-m",
            "readme",
        ],
    );
    git(&c, &["push", "-q", "origin", "HEAD"]);
    assert!(matches!(
        a.pull(None, &ada(), &Resolutions::default()).unwrap(),
        PullOutcome::FastForward { .. }
    ));
    assert!(a.root().join("README.md").is_file());
}

#[test]
fn network_folder_remote_files_at_a_tag_and_discard() {
    let tmp = tempfile::tempdir().unwrap();
    let remote_dir = tmp.path().join("share").join("team.git");
    Workspace::init_bare_remote(&remote_dir).unwrap();
    // A folder that already holds files is refused.
    assert!(Workspace::init_bare_remote(&remote_dir).is_err());
    let mut a = Workspace::init(&tmp.path().join("a"), "Team", &ada()).unwrap();
    write(&a, PROJECT, &project(|_| {}));
    write(&a, "library/parts/example-a.json", "{}\n");
    a.commit_all("Add buck and a part", &ada())
        .unwrap()
        .unwrap();
    a.create_tag("library/v1.0.0", "First", &ada()).unwrap();
    a.set_remote(remote_dir.to_str().unwrap()).unwrap();
    assert!(matches!(a.push(None).unwrap(), PushOutcome::Pushed { .. }));
    let b =
        Workspace::clone_from(remote_dir.to_str().unwrap(), &tmp.path().join("b"), None).unwrap();
    assert_eq!(b.current_branch().unwrap().as_deref(), Some("main"));

    // files_at lists the files of a revision below a prefix.
    write(&a, "library/parts/example-b.json", "{}\n");
    a.commit_all("Add part b", &ada()).unwrap().unwrap();
    assert_eq!(
        a.files_at("library/v1.0.0", "library/parts/").unwrap(),
        vec!["library/parts/example-a.json"]
    );
    assert_eq!(a.files_at("main", "library/parts/").unwrap().len(), 2);

    // discard_changes: changed, deleted and new files return to HEAD; a limited discard
    // leaves the other files alone.
    write(&a, PROJECT, &project(set_op("f_sw", 300e3)));
    std::fs::remove_file(a.root().join("library/parts/example-a.json")).unwrap();
    write(&a, "projects/new.jouleon", "{}\n");
    let only = vec!["projects/new.jouleon".to_string()];
    assert_eq!(a.discard_changes(Some(&only)).unwrap(), only);
    assert!(!a.root().join("projects/new.jouleon").exists());
    assert_eq!(a.status().unwrap().changes.len(), 2);
    let mut all = a.discard_changes(None).unwrap();
    all.sort();
    assert_eq!(all, vec!["library/parts/example-a.json", PROJECT]);
    assert!(a.status().unwrap().changes.is_empty());
    assert_eq!(
        read_project(&a)["study"]["operating_point"]["f_sw"],
        json!(200000.0)
    );
    assert!(a.discard_changes(None).unwrap().is_empty());
}

/// A file that no other device could fetch is refused before it is in the history.
#[test]
fn a_file_over_the_limit_is_not_committed() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = Workspace::init(&tmp.path().join("ws"), "W", &ada()).unwrap();
    let head = ws.status().unwrap().head;
    let path = ws.root().join("big.bin");
    let file = std::fs::File::create(&path).unwrap();
    file.set_len((100 << 20) + 1).unwrap();
    let err = ws.commit_all("Big", &ada()).unwrap_err().to_string();
    assert!(err.contains("big.bin is larger than 100 MiB"), "{err}");
    file.set_len(1000).unwrap();
    assert_eq!(ws.status().unwrap().head, head);
    ws.commit_all("Small", &ada()).unwrap().unwrap();
}
