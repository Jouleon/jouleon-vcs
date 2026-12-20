# jouleon-vcs – agent notes

Owner role: `interfaces` · Full instructions: [docs/agents/implementation/interfaces.md](https://github.com/jouleon/jouleon/blob/main/docs/agents/implementation/interfaces.md)

- Git workspaces (Git support G3, jouleon/jouleon#354; plan `docs/roadmap/git-in-the-app.md` in
  the umbrella repo). Layer 2: depends on `jouleon-io` and `jouleon-library`; used by
  `jouleon-ffi` (app), `jouleon-ai` (read-only tool) and the umbrella CLI.
- No physics, no UI. Files are compared and chosen, never recalculated. The semantic merge lives
  in `jouleon_library::merge` and `jouleon_io::workspace`, not here.
- `gix` only for local work (objects, refs, history, pack indexing), without its network
  features. Wire protocol in `src/protocol.rs` + `src/http.rs` (smart HTTP v0/v1), local remotes
  in `src/remote.rs`. No libgit2 (licence decision by Lukas needed), no `git` program at run time.
- Credentials only from the caller, never written to disk, logs or error texts
  (`tests/http.rs` checks this).
- No merge state on disk: `pull`/`merge_branch` either finish or return the conflicts and change
  nothing; the caller passes `Resolutions` and calls again.
- Check: `scripts/check.sh` (fmt, clippy, tests, Android build check; no wasm: the web demo has
  no Git).

Repository-wide rules: [AGENTS.md](https://github.com/jouleon/jouleon/blob/main/AGENTS.md).
