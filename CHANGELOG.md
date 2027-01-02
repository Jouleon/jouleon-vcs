# Changelog

All notable changes to `jouleon-vcs` are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [3.1.18] - 2027-01-02

### Changed

- Pin jouleon-library 6.0.0 and jouleon-io 15.0.0 (project format 24).

## [3.1.17] - 2026-12-31

### Changed

- Pin jouleon-library 5.0.2 and jouleon-io 14.1.0.

## [3.1.16] - 2026-12-30

### Changed

- Pin jouleon-io 14.0.1 and jouleon-library 5.0.1: faster circuit simulation, same results.

## [3.1.15] - 2026-12-29

### Changed

- Pin jouleon-io 14.0.0 (project format 23) and jouleon-library 5.0.0 (library format 6).

## [3.1.14] - 2026-12-29

### Changed

- Pin jouleon-io 13.0.0 (project format 22) and jouleon-library 4.0.0.

## [3.1.13] - 2026-12-29

### Changed

- Pin jouleon-io 12.0.0 (project format 21) and jouleon-library 3.9.0.

## [3.1.12] - 2026-12-29

### Changed

- Pin jouleon-io 11.1.1 and library 3.8.4.

## [3.1.11] - 2026-12-29

### Changed

- Pin jouleon-library 3.8.3 and jouleon-io 11.1.0.

## [3.1.10] - 2026-12-28

### Changed

- Pin jouleon-io 11.0.0 (project format 20) and jouleon-library 3.8.2.

## [3.1.9] - 2026-12-28

### Fixed

- `commit_all` keeps symbolic links and submodules (#17).
- `restore` refuses files with uncommitted changes (#18).
- Pull, merge and switch of the branch: a file can become a folder and the other way round (#19), a rename that
  changes only upper and lower case keeps the file (#20), and HEAD moves after the files (#21). A file that no
  commit has is never overwritten, also if `status` does not show it (ignored, inside another repository or a
  submodule); if a step fails, the files go back.
- `status` and `diff` write nothing into the repository (#26).

### Changed

- Pin jouleon-io 10.0.2.

## [3.1.8] - 2026-12-28

### Changed

- Pin jouleon-core 3.12.0, jouleon-library 3.8.1 and jouleon-io 10.0.0 (project format 19).

## [3.1.7] - 2026-12-28

### Changed

- Pin jouleon-core 3.11.0, jouleon-library 3.8.0 and jouleon-io 9.0.0 (project format 18).

## [3.1.6] - 2026-12-28

### Changed

- Pin jouleon-core 3.10.0, jouleon-library 3.7.0 and jouleon-io 8.0.0 (project format 17).

## [3.1.5] - 2026-12-28

### Changed

- Pin jouleon-core 3.9.0, jouleon-library 3.6.0 and jouleon-io 7.0.0 (project format 17).

## [3.1.4] - 2026-12-27

### Changed

- Pin jouleon-core 3.8.0, jouleon-library 3.5.0 and jouleon-io 6.0.0 (project format 16).

## [3.1.3] - 2026-12-27

### Security

- Clone, pull, merge, branch switch and restore check the file names of a commit before the first
  file is written, and refuse names that are not plain file names inside the workspace. Files are
  not written through linked folders. Update recommended for everyone who syncs with a remote that
  other people can write to.
- Credentials are no longer sent over plain `http://`, except to this computer (`localhost`,
  `127.0.0.1`, `[::1]`). Use an `https://` address for a server on the network.
- Signing in (device flow) needs an `https://` address too, and requests to this computer do not go
  through a proxy.
- What a remote sends is limited: 100 MiB for one object, 16 MiB for the reference list, 300 000
  files and folders and 128 levels of folders for one commit. A pack of up to 1 GiB goes to the disk
  while it arrives and no longer into memory.

### Changed

- `Workspace::restore` returns an error for a path that neither the revision nor the current
  commit has. Before, it removed such a file from the disk.
- A `.git` folder below the workspace root is never part of a commit. Earlier versions committed its
  files; such a commit can no longer be cloned or pulled. To repair the branch, commit and push once
  with this version on a device that has the workspace: this removes the files from the branch.
- `Workspace::commit_all` refuses a new or changed file over 100 MiB, which other devices could not
  fetch.
- Pin jouleon-io 5.1.1 and jouleon-library 3.4.2.

## [3.1.2] - 2026-12-26

### Changed

- Pin jouleon-io 5.1.0. No code change.

## [3.1.1] - 2026-12-25

### Changed

- Pin jouleon-io 5.0.1 and jouleon-library 3.4.1. No code change.

## [3.1.0] - 2026-12-25

### Changed

- Requires jouleon-io 5.0.0 (project format 15: inductor for every topology with a filter inductor,
  series resistance of the output capacitor) and jouleon-library 3.4.0. A workspace written with
  this version needs it to be read again.

## [3.0.11] - 2026-12-25

### Changed

- Pin jouleon-io 4.3.2. No code change.

## [3.0.10] - 2026-12-24

### Changed

- Pin jouleon-io 4.3.1 and jouleon-library 3.3.0. No code change.

## [3.0.9] - 2026-12-24

### Changed

- Pin jouleon-io 4.3.0 (real switching edges, `jouleon-core` 3.5.0) and jouleon-library 3.2.0. No
  code change.

## [3.0.8] - 2026-12-24

### Changed

- Pin jouleon-io 4.2.0 (PLECS import, `jouleon-core` 3.4.0) and jouleon-library 3.1.4. No code
  change.

## [3.0.7] - 2026-12-24

### Changed

- Pin jouleon-io 4.1.0 and jouleon-library 3.1.3. No code change.

## [3.0.6] - 2026-12-23

### Changed

- Pin jouleon-io 4.0.0 (project format version 14: the controller script of an own circuit) and
  jouleon-library 3.1.2.

## [3.0.5] - 2026-12-23

### Changed

- Pin jouleon-io 3.2.2.

## [3.0.4] - 2026-12-23

### Changed

- Pin jouleon-io 3.2.1.

## [3.0.3] - 2026-12-22

### Changed

- Pin jouleon-io 3.2.0.

## [3.0.2] - 2026-12-21

### Fixed

- A file saved while `pull` downloads is no longer overwritten: `pull` checks the working tree
  again after the download and returns `VcsError::UncommittedChanges`.
- A process that is killed while `pull` or `merge_branch` writes the files no longer makes the
  next commit undo the pulled changes: the files are written first, the branch moves last.

## [3.0.1] - 2026-12-20

### Changed

- Pin jouleon-io 3.1.1 and jouleon-library 3.1.1 (both on jouleon-core 3.1.0), so that every
  repository above links one jouleon-core for release v3.0.0 of Jouleon. No code change.

## [3.0.0] - 2026-12-20

### Added

- First version (Git support G3, jouleon/jouleon#354): workspaces (init, open, clone), status,
  commit, fetch, pull with merge by meaning and user resolutions, push, branches, annotated tags,
  history with readable changes, files at a revision, restore as a new commit, pull request
  links, discarding uncommitted changes, a bare remote in a folder (network drive). Smart HTTP
  client (fetch and push) and local bare remotes; no libgit2.
- GitHub sign-in with the OAuth device flow (`device_flow`, RFC 8628, G4 jouleon/jouleon#355).
