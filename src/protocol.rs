//! Git wire protocol v0/v1 as used over smart HTTP (`Documentation/gitprotocol-pack.txt` and
//! `gitprotocol-http.txt` of Git): the reference advertisement, the upload-pack request for a
//! fetch and the receive-pack request for a push, and their responses.

// Without `https` only local remotes exist, which do not speak the wire protocol.
#![cfg_attr(not(feature = "https"), allow(dead_code))]

use crate::pktline::{self, Packet, Reader};
use crate::VcsError;
use gix::ObjectId;

/// Agent string sent to servers.
pub(crate) const AGENT: &str = concat!("agent=jouleon-vcs/", env!("CARGO_PKG_VERSION"));

/// The references and capabilities a server advertises.
#[derive(Debug, Clone, Default)]
pub(crate) struct Advertisement {
    /// `(name, id)`, e.g. `("refs/heads/main", ...)`; peeled entries (`^{}`) are left out.
    pub refs: Vec<(String, ObjectId)>,
    /// Capabilities of the first line.
    pub caps: Vec<String>,
}

impl Advertisement {
    pub fn get(&self, name: &str) -> Option<ObjectId> {
        self.refs.iter().find(|(n, _)| n == name).map(|(_, id)| *id)
    }

    pub fn has_cap(&self, cap: &str) -> bool {
        self.caps
            .iter()
            .any(|c| c == cap || c.starts_with(&format!("{cap}=")))
    }

    /// The branch HEAD points at, from the `symref=HEAD:refs/heads/x` capability.
    pub fn head_symref(&self) -> Option<String> {
        self.caps
            .iter()
            .find_map(|c| c.strip_prefix("symref=HEAD:").map(str::to_string))
    }
}

/// Parses a v0 reference advertisement. With `http`, the `# service=...` header and its flush
/// come first.
pub(crate) fn parse_advertisement(body: &[u8], http: bool) -> Result<Advertisement, VcsError> {
    let mut r = Reader::new(body);
    if http {
        match r.next_packet()? {
            Some(Packet::Data(d)) if d.starts_with(b"# service=") => {}
            _ => {
                return Err(VcsError::Protocol(
                    "the server does not speak the smart HTTP protocol (no service header)".into(),
                ))
            }
        }
        // Flush after the service line.
        if let Some(Packet::Data(_)) = r.next_packet()? {
            return Err(VcsError::Protocol(
                "missing flush after the service line".into(),
            ));
        }
    }
    let mut adv = Advertisement::default();
    let mut first = true;
    while let Some(p) = r.next_packet()? {
        let line = match p {
            Packet::Flush => break,
            Packet::Data(d) => pktline::trim_lf(d),
        };
        if line.starts_with(b"ERR ") {
            return Err(VcsError::Protocol(
                String::from_utf8_lossy(&line[4..]).into(),
            ));
        }
        if line.starts_with(b"version ") {
            continue; // "version 1"
        }
        let (refpart, caps) = match line.iter().position(|b| *b == 0) {
            Some(i) => (&line[..i], Some(&line[i + 1..])),
            None => (line, None),
        };
        if first {
            if let Some(c) = caps {
                adv.caps = String::from_utf8_lossy(c)
                    .split(' ')
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            first = false;
        }
        let text = String::from_utf8_lossy(refpart);
        let (hex, name) = text
            .split_once(' ')
            .ok_or_else(|| VcsError::Protocol(format!("bad reference line {text:?}")))?;
        if name == "capabilities^{}" || name.ends_with("^{}") {
            continue;
        }
        let id = ObjectId::from_hex(hex.as_bytes())
            .map_err(|_| VcsError::Protocol(format!("bad object id {hex:?}")))?;
        adv.refs.push((name.to_string(), id));
    }
    Ok(adv)
}

/// The upload-pack request body: `wants` (with the capabilities the server offers), `haves`,
/// `done`.
pub(crate) fn upload_request(
    adv: &Advertisement,
    wants: &[ObjectId],
    haves: &[ObjectId],
) -> Vec<u8> {
    let mut caps = Vec::new();
    for c in ["ofs-delta", "side-band-64k", "no-progress"] {
        if adv.has_cap(c) {
            caps.push(c);
        }
    }
    caps.push(AGENT);
    let mut out = Vec::new();
    for (i, w) in wants.iter().enumerate() {
        let line = if i == 0 {
            format!("want {w} {}\n", caps.join(" "))
        } else {
            format!("want {w}\n")
        };
        pktline::write(&mut out, line.as_bytes());
    }
    pktline::flush(&mut out);
    for h in haves {
        pktline::write(&mut out, format!("have {h}\n").as_bytes());
    }
    pktline::write(&mut out, b"done\n");
    out
}

/// The pack bytes of an upload-pack response (after `NAK`/`ACK`, de-multiplexed when the
/// server uses side-band).
pub(crate) fn upload_response_pack(body: &[u8]) -> Result<Vec<u8>, VcsError> {
    let mut r = Reader::new(body);
    // ACK/NAK lines until the pack starts.
    loop {
        let rest = r.rest();
        if rest.starts_with(b"PACK") {
            return Ok(rest.to_vec());
        }
        match r.next_packet()? {
            None => return Ok(Vec::new()),
            Some(Packet::Flush) => continue,
            Some(Packet::Data(d)) => {
                if d.starts_with(b"NAK") || d.starts_with(b"ACK ") {
                    continue;
                }
                if d.starts_with(b"ERR ") {
                    return Err(VcsError::Protocol(String::from_utf8_lossy(&d[4..]).into()));
                }
                // Side-band packet: first byte is the band.
                let mut pack = Vec::new();
                let mut packet = Some(d);
                loop {
                    if let Some(d) = packet {
                        match d.first() {
                            Some(1) => pack.extend_from_slice(&d[1..]),
                            Some(2) => {}
                            Some(3) => {
                                return Err(VcsError::Protocol(
                                    String::from_utf8_lossy(&d[1..]).trim().to_string(),
                                ))
                            }
                            _ => {
                                return Err(VcsError::Protocol(
                                    "unexpected data in the fetch response".into(),
                                ))
                            }
                        }
                    }
                    packet = match r.next_packet()? {
                        Some(Packet::Data(d)) => Some(d),
                        Some(Packet::Flush) | None => return Ok(pack),
                    };
                }
            }
        }
    }
}

/// One reference update of a push.
#[derive(Debug, Clone)]
pub(crate) struct Command {
    pub old: ObjectId,
    pub new: ObjectId,
    pub name: String,
}

/// The receive-pack request: commands (capabilities on the first), flush, pack.
pub(crate) fn receive_request(adv: &Advertisement, commands: &[Command], pack: &[u8]) -> Vec<u8> {
    let mut caps = vec!["report-status"];
    if adv.has_cap("side-band-64k") {
        caps.push("side-band-64k");
    }
    if adv.has_cap("quiet") {
        caps.push("quiet");
    }
    caps.push(AGENT);
    let mut out = Vec::new();
    for (i, c) in commands.iter().enumerate() {
        let mut line = format!("{} {} {}", c.old, c.new, c.name).into_bytes();
        if i == 0 {
            line.push(0);
            line.extend_from_slice(caps.join(" ").as_bytes());
        }
        line.push(b'\n');
        pktline::write(&mut out, &line);
    }
    pktline::flush(&mut out);
    out.extend_from_slice(pack);
    out
}

/// Per reference of a push: its name and `Ok` or the remote's reason.
pub(crate) type Report = Vec<(String, Result<(), String>)>;

/// Status of each reference after a push: `(name, Ok(()) or Err(reason))`.
pub(crate) fn parse_report_status(
    body: &[u8],
    side_band: bool,
) -> Result<Report, VcsError> {
    let report: Vec<u8> = if side_band {
        let mut r = Reader::new(body);
        let mut inner = Vec::new();
        while let Some(p) = r.next_packet()? {
            if let Packet::Data(d) = p {
                match d.first() {
                    Some(1) => inner.extend_from_slice(&d[1..]),
                    Some(2) => {}
                    Some(3) => {
                        return Err(VcsError::Rejected(
                            String::from_utf8_lossy(&d[1..]).trim().to_string(),
                        ))
                    }
                    _ => return Err(VcsError::Protocol("bad side-band packet".into())),
                }
            }
        }
        inner
    } else {
        body.to_vec()
    };
    let mut r = Reader::new(&report);
    let mut out = Vec::new();
    let mut unpack_ok = false;
    while let Some(p) = r.next_packet()? {
        let Packet::Data(d) = p else { break };
        let line = String::from_utf8_lossy(pktline::trim_lf(d)).to_string();
        if let Some(rest) = line.strip_prefix("unpack ") {
            if rest != "ok" {
                return Err(VcsError::Rejected(format!("unpack failed: {rest}")));
            }
            unpack_ok = true;
        } else if let Some(name) = line.strip_prefix("ok ") {
            out.push((name.to_string(), Ok(())));
        } else if let Some(rest) = line.strip_prefix("ng ") {
            let (name, reason) = rest.split_once(' ').unwrap_or((rest, "rejected"));
            out.push((name.to_string(), Err(reason.to_string())));
        }
    }
    if !unpack_ok {
        return Err(VcsError::Protocol(
            "no unpack status in the push response".into(),
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(lines: &[&[u8]]) -> Vec<u8> {
        let mut out = Vec::new();
        for l in lines {
            if l.is_empty() {
                pktline::flush(&mut out);
            } else {
                pktline::write(&mut out, l);
            }
        }
        out
    }

    const A: &str = "1111111111111111111111111111111111111111";
    const B: &str = "2222222222222222222222222222222222222222";

    #[test]
    fn advertisement_with_service_header() {
        let first = format!(
            "{A} HEAD\0multi_ack side-band-64k ofs-delta symref=HEAD:refs/heads/main agent=git/2\n"
        );
        let body = pkt(&[
            b"# service=git-upload-pack\n",
            b"",
            first.as_bytes(),
            format!("{A} refs/heads/main\n").as_bytes(),
            format!("{B} refs/tags/v1\n").as_bytes(),
            format!("{A} refs/tags/v1^{{}}\n").as_bytes(),
            b"",
        ]);
        let adv = parse_advertisement(&body, true).unwrap();
        assert_eq!(adv.refs.len(), 3);
        assert_eq!(adv.get("refs/tags/v1").unwrap().to_string(), B);
        assert!(adv.has_cap("side-band-64k"));
        assert_eq!(adv.head_symref().as_deref(), Some("refs/heads/main"));
    }

    #[test]
    fn empty_repository_advertisement() {
        let zero = "0000000000000000000000000000000000000000";
        let line = format!("{zero} capabilities^{{}}\0report-status delete-refs\n");
        let body = pkt(&[b"# service=git-receive-pack\n", b"", line.as_bytes(), b""]);
        let adv = parse_advertisement(&body, true).unwrap();
        assert!(adv.refs.is_empty());
        assert!(adv.has_cap("report-status"));
    }

    #[test]
    fn report_status_with_and_without_side_band() {
        let report = pkt(&[
            b"unpack ok\n",
            b"ok refs/heads/main\n",
            b"ng refs/heads/x non-fast-forward\n",
            b"",
        ]);
        let plain = parse_report_status(&report, false).unwrap();
        assert_eq!(plain[0], ("refs/heads/main".to_string(), Ok(())));
        assert_eq!(
            plain[1],
            (
                "refs/heads/x".to_string(),
                Err("non-fast-forward".to_string())
            )
        );
        let mut band = vec![1u8];
        band.extend_from_slice(&report);
        let wrapped = pkt(&[&band, b""]);
        assert_eq!(parse_report_status(&wrapped, true).unwrap(), plain);
    }

    #[test]
    fn fetch_response_without_and_with_side_band() {
        let mut raw = pkt(&[b"NAK\n"]);
        raw.extend_from_slice(b"PACKdata");
        assert_eq!(upload_response_pack(&raw).unwrap(), b"PACKdata");
        let banded = pkt(&[b"NAK\n", b"\x02progress", b"\x01PACK", b"\x01data", b""]);
        assert_eq!(upload_response_pack(&banded).unwrap(), b"PACKdata");
        let err = pkt(&[b"NAK\n", b"\x03boom\n"]);
        assert!(upload_response_pack(&err).is_err());
    }
}
