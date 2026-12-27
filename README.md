# jouleon-vcs

Git workspaces for [Jouleon](https://github.com/jouleon/jouleon): the user's projects and own part
library in an ordinary Git repository, synced between devices and shared with a team.

- **Workspace:** `jouleon-workspace.json`, `projects/<slug>.jouleon`, `library/parts/<id>.json`
  (layout and file formats in `jouleon-io`'s `workspace` module). Results are never committed.
- **Sync:** commit, fetch, pull, push against any Git host over https (smart HTTP) or a local
  bare repository. No Jouleon server. Credentials are sent over https only (plain http only to
  `localhost`, `127.0.0.1` and `[::1]`); plain http without credentials works.
- **Checked input:** a commit with file names that lead out of the workspace or into `.git` is
  refused before a file is written. A file may have 100 MiB, a commit 300 000 files and folders.
- **Merge by meaning:** project, library and manifest files merge value by value
  (`jouleon_io::workspace::merge_file`); only the same value changed differently on two sides is
  a conflict, which the user resolves (mine, theirs, or both as copies). An unresolved merge
  changes nothing on disk.
- **Versions and team work:** annotated tags (`project/<slug>/vX.Y.Z`, `library/vX.Y.Z`),
  branches, history with readable changes (`f_sw: 200 kHz → 250 kHz`), restore as a new commit,
  pull request links for GitHub, GitLab and Gitea.

```rust,no_run
use jouleon_vcs::{Credentials, Resolutions, Signature, Workspace};
# fn main() -> Result<(), jouleon_vcs::VcsError> {
let me = Signature { name: "Ada".into(), email: "ada@example.com".into() };
let token = Credentials { username: "x-access-token".into(), token: "…".into() };
let mut ws = Workspace::clone_from("https://github.com/acme/power-stage.git", "ws".as_ref(), Some(&token))?;
// … the app saves projects into ws.root() …
ws.commit_all("Buck 48→12 V: f_sw 200 kHz → 250 kHz", &me)?;
ws.pull(Some(&token), &me, &Resolutions::default())?;
ws.push(Some(&token))?;
# Ok(()) }
```

Local Git work goes through [gitoxide](https://github.com/GitoxideLabs/gitoxide) (`gix`, pure
Rust); the network protocol (smart HTTP v0/v1, fetch and push) is implemented in this crate,
because `gix` 0.91 cannot push yet. TLS: rustls with the operating system's root certificates.
Builds for Windows, Linux and Android; no libgit2, no `git` program needed.

## Use

```toml
[dependencies]
jouleon-vcs = { git = "https://github.com/jouleon/jouleon-vcs", tag = "v3.0.0", version = "3.0.0" }
```

Feature `https` (default) adds remotes over http(s); without it only local remotes work.

## Development

`scripts/check.sh` runs the same checks as CI (fmt, clippy, tests, Android build check). The
tests run a local bare repository and Git's own `git http-backend` behind a tiny HTTP server
(skipped where `git` is not installed). `JOULEON_VCS_NETWORK_TESTS=1 cargo test` also fetches
from GitHub over https. Rules: [AGENTS.md](AGENTS.md) and the repository-wide
[AGENTS.md](https://github.com/jouleon/jouleon/blob/main/AGENTS.md).

## Licence

AGPL-3.0-or-later, with a commercial licence available; see [LICENSING.md](LICENSING.md).
