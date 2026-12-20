# Changelog

All notable changes to `jouleon-vcs` are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crate follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [3.0.0] - 2026-12-20

### Added

- First version (Git support G3, jouleon/jouleon#354): workspaces (init, open, clone), status,
  commit, fetch, pull with merge by meaning and user resolutions, push, branches, annotated tags,
  history with readable changes, files at a revision, restore as a new commit, pull request
  links, discarding uncommitted changes, a bare remote in a folder (network drive). Smart HTTP
  client (fetch and push) and local bare remotes; no libgit2.
- GitHub sign-in with the OAuth device flow (`device_flow`, RFC 8628, G4 jouleon/jouleon#355).
