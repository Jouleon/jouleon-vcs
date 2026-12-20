//! Pack files: the objects a remote lacks, written as a version-2 pack without deltas, and
//! received packs indexed into the object database.
//!
//! Pack format: `Documentation/gitformat-pack.txt` of Git ("PACK", version 2, object count,
//! per object a type-and-size header and the zlib-deflated data, SHA-1 trailer of everything
//! before it).

use crate::error::GitResult;
use crate::git;
use crate::VcsError;
use gix::objs::Kind;
use gix::ObjectId;
use std::collections::HashSet;

/// The objects reachable from `tips` that are not reachable from `haves` (commits, their trees
/// and blobs, and annotated tag objects among `tips`), in an order a pack accepts.
///
/// `haves` that are not in the repository are ignored. Trees and blobs are compared against
/// the trees of the boundary commits (parents of new commits that the remote has), as Git does;
/// an object the remote has in older history may be sent again, which is harmless.
pub(crate) fn objects_to_send(
    repo: &gix::Repository,
    tips: &[ObjectId],
    haves: &[ObjectId],
) -> Result<Vec<ObjectId>, VcsError> {
    // Commits the remote has: everything reachable from haves we know.
    let mut have_commits = HashSet::new();
    let mut stack: Vec<ObjectId> = Vec::new();
    for h in haves {
        if repo.has_object(h) {
            if let Ok(c) = git::peel(repo, *h) {
                stack.push(c);
            }
        }
    }
    while let Some(c) = stack.pop() {
        if !have_commits.insert(c) {
            continue;
        }
        if let Ok(d) = git::commit(repo, c) {
            stack.extend(d.parents);
        }
    }

    let mut out = Vec::new();
    let mut sent = HashSet::new();
    let mut new_commits = Vec::new();
    let mut boundary = HashSet::new();
    for tip in tips {
        let mut id = *tip;
        // Annotated tags: the tag objects themselves, then their target.
        loop {
            let (kind, data) = git::read(repo, id)?;
            if kind != Kind::Tag {
                break;
            }
            if sent.insert(id) {
                out.push(id);
            }
            id = gix::objs::TagRef::from_bytes(&data, repo.object_hash())
                .git()?
                .target();
        }
        let mut stack = vec![id];
        while let Some(c) = stack.pop() {
            if have_commits.contains(&c) {
                boundary.insert(c);
                continue;
            }
            if !sent.insert(c) {
                continue;
            }
            let d = git::commit(repo, c)?;
            new_commits.push((c, d.tree));
            stack.extend(d.parents);
        }
    }
    let mut excluded = HashSet::new();
    for b in &boundary {
        git::tree_closure(repo, git::commit(repo, *b)?.tree, &mut excluded)?;
    }
    for (c, _) in &new_commits {
        out.push(*c);
    }
    for (_, tree) in &new_commits {
        let mut objs = HashSet::new();
        git::tree_closure(repo, *tree, &mut objs)?;
        let mut objs: Vec<ObjectId> = objs.into_iter().collect();
        objs.sort();
        for o in objs {
            if !excluded.contains(&o) && sent.insert(o) {
                out.push(o);
            }
        }
    }
    Ok(out)
}

/// Writes `objects` (read from `repo`) as a version-2 pack.
pub(crate) fn write_pack(
    repo: &gix::Repository,
    objects: &[ObjectId],
) -> Result<Vec<u8>, VcsError> {
    use std::io::Write;
    let mut pack = Vec::new();
    pack.extend_from_slice(b"PACK");
    pack.extend_from_slice(&2u32.to_be_bytes());
    let count = u32::try_from(objects.len())
        .map_err(|_| VcsError::Invalid("too many objects for one pack".into()))?;
    pack.extend_from_slice(&count.to_be_bytes());
    for id in objects {
        let (kind, data) = git::read(repo, *id)?;
        let type_bits: u8 = match kind {
            Kind::Commit => 1,
            Kind::Tree => 2,
            Kind::Blob => 3,
            Kind::Tag => 4,
        };
        // Header: MSB continuation, 3 type bits, 4 low size bits, then 7 bits per byte.
        let mut size = data.len();
        let mut byte = (type_bits << 4) | (size & 0x0f) as u8;
        size >>= 4;
        while size > 0 {
            pack.push(byte | 0x80);
            byte = (size & 0x7f) as u8;
            size >>= 7;
        }
        pack.push(byte);
        let mut z = gix::zlib::stream::deflate::Write::new(Vec::new(), Default::default());
        z.write_all(&data)?;
        z.flush()?;
        pack.extend_from_slice(&z.into_inner());
    }
    let mut h = gix::hash::hasher(repo.object_hash());
    h.update(&pack);
    let digest = h.try_finalize().git()?;
    pack.extend_from_slice(digest.as_bytes());
    Ok(pack)
}

/// Indexes the pack `data` into the repository's object database (`objects/pack/`).
pub(crate) fn import_pack(repo: &gix::Repository, data: &[u8]) -> Result<(), VcsError> {
    if data.is_empty() || data.get(8..12) == Some(&[0, 0, 0, 0]) {
        return Ok(()); // no pack, or a pack without objects
    }
    let dir = repo.objects.store_ref().path().join("pack");
    std::fs::create_dir_all(&dir)?;
    let mut reader = std::io::BufReader::new(data);
    let interrupt = std::sync::atomic::AtomicBool::new(false);
    gix_pack::Bundle::write_to_directory(
        &mut reader,
        Some(&dir),
        &mut gix::progress::Discard,
        &interrupt,
        None::<gix::objs::find::Never>,
        repo.object_hash(),
        gix_pack::bundle::write::Options::default(),
    )
    .git()?;
    Ok(())
}
