//! Three-way merge of two commits' trees. Files changed on one side only are taken from that
//! side; project, library record and manifest files changed on both sides merge by meaning
//! ([`jouleon_io::workspace::merge_file`]); everything else changed on both sides, and a file
//! removed on one side but changed on the other, is a conflict of the whole file.

use crate::git::{self, Files};
use crate::VcsError;
use gix::objs::Kind;
use jouleon_io::workspace::{self as ws, FileConflict, FileMerge, WorkspaceFileKind};
use jouleon_library::merge::Side;
use std::collections::BTreeMap;

/// How to settle a conflicting file as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChoice {
    /// Keep the local version (a local removal stays removed).
    Ours,
    /// Take the incoming version (an incoming removal removes the file).
    Theirs,
    /// Keep the local version and add the incoming one as a copy next to it
    /// (`<name>-theirs.<ext>`; a project's name and a library record's id get the suffix too).
    Both,
}

/// The user's choices for a merge: per file either a choice for the whole file or, for files
/// that merge by meaning, a side per conflicting value (keyed by the value's path text, e.g.
/// `study.operating_point.f_sw`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resolutions {
    /// File path → side per conflicting value.
    pub values: BTreeMap<String, BTreeMap<String, Side>>,
    /// File path → choice for the whole file (wins over `values`).
    pub files: BTreeMap<String, FileChoice>,
}

/// A file that needs the user's decision.
#[derive(Debug, Clone, PartialEq)]
pub struct ConflictFile {
    /// Path in the workspace.
    pub path: String,
    /// Values changed differently on both sides (resolvable one by one via
    /// [`Resolutions::values`]); empty when only a whole-file choice is possible.
    pub values: Vec<FileConflict>,
    /// Why the file cannot merge by value, when it cannot: both sides changed a file that does
    /// not merge by meaning, one side removed it, or the combined changes do not form a valid
    /// file. `None` when [`ConflictFile::values`] lists the conflicts.
    pub reason: Option<String>,
    /// The local side removed the file.
    pub removed_here: bool,
    /// The incoming side removed the file.
    pub removed_there: bool,
}

/// Result of [`merge_trees`]: the merged files, or the conflicts that block it.
pub(crate) enum TreeMerge {
    Merged(Files),
    Conflicts(Vec<ConflictFile>),
}

fn text(
    repo: &gix::Repository,
    entry: Option<&(gix::ObjectId, gix::objs::tree::EntryMode)>,
) -> Result<Option<String>, VcsError> {
    match entry {
        None => Ok(None),
        Some((id, _)) => {
            let (_, data) = git::read(repo, *id)?;
            Ok(Some(String::from_utf8_lossy(&data).into_owned()))
        }
    }
}

/// Merges `ours` and `theirs` against `base` with the user's `res`.
pub(crate) fn merge_trees(
    repo: &gix::Repository,
    base: &Files,
    ours: &Files,
    theirs: &Files,
    res: &Resolutions,
) -> Result<TreeMerge, VcsError> {
    let mut out = Files::new();
    let mut conflicts = Vec::new();
    let mut paths: Vec<&String> = ours
        .keys()
        .chain(theirs.keys())
        .chain(base.keys())
        .collect();
    paths.sort();
    paths.dedup();
    for path in paths {
        let (b, o, t) = (base.get(path), ours.get(path), theirs.get(path));
        let pick = |e: Option<&(gix::ObjectId, gix::objs::tree::EntryMode)>, out: &mut Files| {
            if let Some(e) = e {
                out.insert(path.clone(), *e);
            }
        };
        if o == t || t == b {
            pick(o, &mut out);
            continue;
        }
        if o == b {
            pick(t, &mut out);
            continue;
        }
        // Changed on both sides.
        if let Some(choice) = res.files.get(path) {
            apply_choice(repo, path, *choice, o, t, &mut out)?;
            continue;
        }
        let kind = ws::file_kind(path);
        let removed_here = o.is_none();
        let removed_there = t.is_none();
        if removed_here || removed_there || kind == WorkspaceFileKind::Other {
            let reason = if removed_here {
                "removed here and changed there"
            } else if removed_there {
                "changed here and removed there"
            } else {
                "changed on both sides (this file does not merge by meaning)"
            };
            conflicts.push(ConflictFile {
                path: path.clone(),
                values: Vec::new(),
                reason: Some(reason.into()),
                removed_here,
                removed_there,
            });
            continue;
        }
        let (bt, ot, tt) = (text(repo, b)?, text(repo, o)?, text(repo, t)?);
        let (ot, tt) = (ot.unwrap_or_default(), tt.unwrap_or_default());
        let empty = BTreeMap::new();
        let values = res.values.get(path).unwrap_or(&empty);
        let merged = match ws::merge_file(kind, bt.as_deref(), &ot, &tt, values) {
            Ok(m) => m,
            Err(e) => FileMerge::Invalid(e.to_string()),
        };
        match merged {
            FileMerge::Clean(s) => {
                let id = git::write(repo, Kind::Blob, s.as_bytes())?;
                let mode = o
                    .map(|e| e.1)
                    .unwrap_or_else(|| gix::objs::tree::EntryKind::Blob.into());
                out.insert(path.clone(), (id, mode));
            }
            FileMerge::Conflicts(values) => conflicts.push(ConflictFile {
                path: path.clone(),
                values,
                reason: None,
                removed_here: false,
                removed_there: false,
            }),
            FileMerge::Invalid(why) => conflicts.push(ConflictFile {
                path: path.clone(),
                values: Vec::new(),
                reason: Some(format!(
                    "the combined changes do not form a valid file: {why}"
                )),
                removed_here: false,
                removed_there: false,
            }),
        }
    }
    Ok(if conflicts.is_empty() {
        TreeMerge::Merged(out)
    } else {
        TreeMerge::Conflicts(conflicts)
    })
}

fn apply_choice(
    repo: &gix::Repository,
    path: &str,
    choice: FileChoice,
    o: Option<&(gix::ObjectId, gix::objs::tree::EntryMode)>,
    t: Option<&(gix::ObjectId, gix::objs::tree::EntryMode)>,
    out: &mut Files,
) -> Result<(), VcsError> {
    match choice {
        FileChoice::Ours => {
            if let Some(e) = o {
                out.insert(path.to_string(), *e);
            }
        }
        FileChoice::Theirs => {
            if let Some(e) = t {
                out.insert(path.to_string(), *e);
            }
        }
        FileChoice::Both => {
            let submodule = |e: &&(gix::ObjectId, gix::objs::tree::EntryMode)| {
                e.1.kind() == gix::objs::tree::EntryKind::Commit
            };
            if o.is_some() && t.filter(submodule).is_some() {
                return Err(VcsError::Invalid(format!(
                    "{path} is a submodule and cannot be kept twice; choose one side"
                )));
            }
            if let Some(e) = o {
                out.insert(path.to_string(), *e);
            }
            if let Some(e) = t {
                if o.is_none() {
                    out.insert(path.to_string(), *e);
                } else {
                    let (copy_path, data) = theirs_copy(repo, path, e.0)?;
                    let id = git::write(repo, Kind::Blob, &data)?;
                    out.insert(copy_path, (id, e.1));
                }
            }
        }
    }
    Ok(())
}

/// Path and content of the "theirs" copy of a conflicting file.
fn theirs_copy(
    repo: &gix::Repository,
    path: &str,
    id: gix::ObjectId,
) -> Result<(String, Vec<u8>), VcsError> {
    let (_, data) = git::read(repo, id)?;
    let with_suffix = |p: &str| match p.rsplit_once('.') {
        Some((stem, ext)) if !stem.ends_with('/') && !stem.is_empty() => {
            format!("{stem}-theirs.{ext}")
        }
        _ => format!("{p}-theirs"),
    };
    let kind = ws::file_kind(path);
    let text = String::from_utf8_lossy(&data);
    match kind {
        WorkspaceFileKind::Project => {
            if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(name) = v.get("name").and_then(|n| n.as_str()) {
                    v["name"] = format!("{name} (theirs)").into();
                }
                if let Ok(s) = ws::canonical(kind, &v.to_string()) {
                    return Ok((with_suffix(path), s.into_bytes()));
                }
            }
        }
        WorkspaceFileKind::LibraryRecord => {
            if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(rid) = v.get("id").and_then(|n| n.as_str()).map(str::to_string) {
                    let new_id = format!("{rid}-theirs");
                    v["id"] = new_id.clone().into();
                    if let Ok(s) = ws::canonical(kind, &v.to_string()) {
                        return Ok((ws::library_record_path(&new_id), s.into_bytes()));
                    }
                }
            }
        }
        _ => {}
    }
    Ok((with_suffix(path), data))
}
