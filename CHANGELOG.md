# Changelog

All notable changes to `jouleon-vcs` are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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
