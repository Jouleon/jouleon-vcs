//! Remotes: a smart HTTP server ([`crate::http`]) or a local bare repository (a path or a
//! `file://` URL), with the same three operations: list references, fetch objects, push
//! reference updates.

use crate::protocol::{self, Advertisement, Command};
use crate::{git, pack, VcsError};
use gix::ObjectId;
use std::path::PathBuf;

/// Credentials for an https remote: user name and token (personal access token or OAuth token),
/// sent as HTTP basic authentication. For GitHub any user name works with a token.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    /// User name (for GitHub tokens e.g. `x-access-token`).
    pub username: String,
    /// The token or password. Never shown in `Debug` output or errors.
    pub token: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("username", &self.username)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// A connected remote.
pub(crate) enum Remote {
    Local(PathBuf),
    #[cfg(feature = "https")]
    Http(crate::http::HttpRemote),
}

/// `url` without user info, for display and storing in the Git config.
pub(crate) fn display_url(url: &str) -> String {
    #[cfg(feature = "https")]
    {
        crate::http::split_userinfo(url).0
    }
    #[cfg(not(feature = "https"))]
    {
        url.to_string()
    }
}

impl Remote {
    /// Connects to `url`: `http(s)://…`, `file://…` or a local path.
    pub fn connect(url: &str, creds: Option<&Credentials>) -> Result<Self, VcsError> {
        if url.starts_with("http://") || url.starts_with("https://") {
            #[cfg(feature = "https")]
            {
                return Ok(Remote::Http(crate::http::HttpRemote::new(url, creds)?));
            }
            #[cfg(not(feature = "https"))]
            {
                let _ = creds;
                return Err(VcsError::Invalid(
                    "this build has no https support (feature `https`)".into(),
                ));
            }
        }
        if url.contains("://") && !url.starts_with("file://") {
            return Err(VcsError::Invalid(format!(
                "unsupported remote URL {url}: use https:// or a local folder"
            )));
        }
        let path = PathBuf::from(url.strip_prefix("file://").unwrap_or(url));
        Ok(Remote::Local(path))
    }

    fn open_local(path: &std::path::Path) -> Result<gix::Repository, VcsError> {
        crate::git::open(path).map_err(|e| {
            VcsError::Network(format!(
                "cannot open the repository {}: {e}",
                path.display()
            ))
        })
    }

    /// The remote's references (branches and tags).
    pub fn list(&self, for_push: bool) -> Result<Advertisement, VcsError> {
        #[cfg(not(feature = "https"))]
        let _ = for_push;
        match self {
            Remote::Local(path) => {
                let r = Self::open_local(path)?;
                let mut adv = Advertisement::default();
                for prefix in ["refs/heads/", "refs/tags/"] {
                    adv.refs.extend(git::refs_with_prefix(&r, prefix)?);
                }
                if let Ok(Some(name)) = r.head_name() {
                    adv.caps.push(format!("symref=HEAD:{}", name.as_bstr()));
                }
                Ok(adv)
            }
            #[cfg(feature = "https")]
            Remote::Http(h) => h.advertise(if for_push {
                crate::http::Service::ReceivePack
            } else {
                crate::http::Service::UploadPack
            }),
        }
    }

    /// Fetches the objects of `wants` (and everything they reach) into `local`, telling the
    /// remote about the local commits `haves`.
    pub fn fetch(
        &self,
        local: &gix::Repository,
        adv: &Advertisement,
        wants: &[ObjectId],
        haves: &[ObjectId],
    ) -> Result<(), VcsError> {
        let wants: Vec<ObjectId> = wants
            .iter()
            .copied()
            .filter(|w| !local.has_object(w))
            .collect();
        if wants.is_empty() {
            return Ok(());
        }
        let _ = adv;
        match self {
            Remote::Local(path) => {
                let r = Self::open_local(path)?;
                let objs = pack::objects_to_send(&r, &wants, haves)?;
                let data = pack::write_pack(&r, &objs)?;
                pack::import_pack(local, &data[..], Some(pack::MAX_OBJECT))
            }
            #[cfg(feature = "https")]
            Remote::Http(h) => {
                let req = protocol::upload_request(adv, &wants, haves);
                h.fetch(&req, |data| {
                    pack::import_pack(local, data, Some(pack::MAX_OBJECT))
                })
            }
        }
    }

    /// Pushes `commands` with the objects from `local` the remote lacks. Returns per reference
    /// `Ok` or the remote's reason.
    pub fn push(
        &self,
        local: &gix::Repository,
        adv: &Advertisement,
        commands: &[Command],
    ) -> Result<protocol::Report, VcsError> {
        let zero = ObjectId::null(local.object_hash());
        let tips: Vec<ObjectId> = commands
            .iter()
            .filter(|c| c.new != zero)
            .map(|c| c.new)
            .collect();
        let haves: Vec<ObjectId> = adv.refs.iter().map(|(_, id)| *id).collect();
        let objs = pack::objects_to_send(local, &tips, &haves)?;
        let data = pack::write_pack(local, &objs)?;
        match self {
            Remote::Local(path) => {
                let r = Self::open_local(path)?;
                if r.workdir().is_some() {
                    return Err(VcsError::Invalid(format!(
                        "{} is not a bare repository; push only to bare repositories",
                        path.display()
                    )));
                }
                // Own objects: also those of a history from before the limit.
                pack::import_pack(&r, &data[..], None)?;
                let mut out = Vec::new();
                for c in commands {
                    let current = git::ref_target(&r, &c.name)?;
                    let expected = (c.old != zero).then_some(c.old);
                    if current != expected {
                        out.push((c.name.clone(), Err("stale info (fetch first)".into())));
                        continue;
                    }
                    if c.new == zero {
                        git::delete_ref(&r, &c.name)?;
                    } else {
                        // Branches only move forward unless the reference is new.
                        if let (Some(old), true) = (expected, c.name.starts_with("refs/heads/")) {
                            let new_commit = git::peel(&r, c.new)?;
                            if !git::is_ancestor(&r, old, new_commit)? {
                                out.push((c.name.clone(), Err("non-fast-forward".into())));
                                continue;
                            }
                        }
                        git::set_ref(&r, &c.name, c.new, Some(expected), "push")?;
                    }
                    out.push((c.name.clone(), Ok(())));
                }
                // A fresh bare repository's HEAD names a branch that may not exist; point it at
                // the first pushed branch so clones check something out.
                if let Ok(Some(head)) = r.head_name() {
                    let head = head.as_bstr().to_string();
                    if git::ref_id(&r, &head)?.is_none() {
                        if let Some(c) = commands.iter().find(|c| c.name.starts_with("refs/heads/"))
                        {
                            let head_file = r.git_dir().join("HEAD");
                            std::fs::write(head_file, format!("ref: {}\n", c.name))?;
                        }
                    }
                }
                Ok(out)
            }
            #[cfg(feature = "https")]
            Remote::Http(h) => {
                let req = protocol::receive_request(adv, commands, &data);
                let resp = h.push(&req)?;
                protocol::parse_report_status(&resp, adv.has_cap("side-band-64k"))
            }
        }
    }
}
