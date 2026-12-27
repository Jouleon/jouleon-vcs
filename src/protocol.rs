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

/// The pack in an upload-pack response (after `NAK`/`ACK`, de-multiplexed when the server uses
/// side-band), read while it arrives.
#[cfg(feature = "https")]
pub(crate) struct PackReader<R> {
    from: R,
    state: PackState,
    /// Why reading failed; the [`std::io::Error`] only says that it did.
    pub error: Option<VcsError>,
}

#[cfg(feature = "https")]
enum PackState {
    /// Before the pack.
    Start,
    /// The pack follows as it is; first these bytes that were read ahead.
    Raw(std::io::Cursor<[u8; 4]>),
    /// Side-band packets; the rest of the current one.
    Bands(std::io::Cursor<Vec<u8>>),
    End,
}

#[cfg(feature = "https")]
impl<R: std::io::Read> PackReader<R> {
    pub fn new(from: R) -> Self {
        PackReader {
            from,
            state: PackState::Start,
            error: None,
        }
    }

    /// The next packet of the response; `None` at its end.
    fn packet(&mut self) -> Result<Option<PackPacket>, VcsError> {
        use std::io::Read;
        let mut head = Vec::new();
        self.from.by_ref().take(4).read_to_end(&mut head)?;
        if head.is_empty() {
            return Ok(None);
        }
        let bad = || VcsError::Protocol("damaged packet in the fetch response".into());
        let head: [u8; 4] = head.try_into().map_err(|_| bad())?;
        if &head == b"PACK" {
            return Ok(Some(PackPacket::Raw(head)));
        }
        let len = std::str::from_utf8(&head)
            .ok()
            .and_then(|h| usize::from_str_radix(h, 16).ok())
            .ok_or_else(bad)?;
        match len {
            0 => Ok(Some(PackPacket::Flush)),
            1..=3 => Err(bad()),
            _ => {
                let mut data = vec![0; len - 4]; // at most 64 KiB
                self.from.read_exact(&mut data)?;
                Ok(Some(PackPacket::Data(data)))
            }
        }
    }

    fn fail(&mut self, e: VcsError) -> std::io::Error {
        self.state = PackState::End;
        let message = e.to_string();
        self.error = Some(e);
        std::io::Error::other(message)
    }

    /// The state after the current packet.
    fn next(&mut self) -> Result<PackState, VcsError> {
        let mut started = matches!(self.state, PackState::Bands(_));
        loop {
            let data = match self.packet()? {
                None => return Ok(PackState::End),
                Some(PackPacket::Flush) if started => return Ok(PackState::End),
                Some(PackPacket::Flush) => continue,
                Some(PackPacket::Raw(head)) if !started => {
                    return Ok(PackState::Raw(std::io::Cursor::new(head)))
                }
                Some(PackPacket::Raw(_)) => {
                    return Err(VcsError::Protocol(
                        "unexpected data in the fetch response".into(),
                    ))
                }
                Some(PackPacket::Data(d)) => d,
            };
            if !started {
                if data.starts_with(b"NAK") || data.starts_with(b"ACK ") {
                    continue;
                }
                if let Some(e) = data.strip_prefix(b"ERR ") {
                    return Err(VcsError::Protocol(String::from_utf8_lossy(e).into()));
                }
            }
            // Side-band packet: first byte is the band.
            match data.first() {
                Some(1) => {
                    let mut c = std::io::Cursor::new(data);
                    c.set_position(1);
                    return Ok(PackState::Bands(c));
                }
                Some(2) => started = true, // progress
                Some(3) => {
                    return Err(VcsError::Protocol(
                        String::from_utf8_lossy(&data[1..]).trim().to_string(),
                    ))
                }
                _ => {
                    return Err(VcsError::Protocol(
                        "unexpected data in the fetch response".into(),
                    ))
                }
            }
        }
    }
}

#[cfg(feature = "https")]
enum PackPacket {
    Raw([u8; 4]),
    Flush,
    Data(Vec<u8>),
}

#[cfg(feature = "https")]
impl<R: std::io::Read> std::io::Read for PackReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let n = match &mut self.state {
                PackState::Start => 0,
                PackState::Raw(head) => match head.read(buf)? {
                    0 => {
                        return match self.from.read(buf) {
                            Ok(n) => Ok(n),
                            Err(e) => Err(self.fail(e.into())),
                        }
                    }
                    n => n,
                },
                PackState::Bands(rest) => rest.read(buf)?,
                PackState::End => return Ok(0),
            };
            if n > 0 {
                return Ok(n);
            }
            self.state = match self.next() {
                Ok(s) => s,
                Err(e) => return Err(self.fail(e)),
            };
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
pub(crate) fn parse_report_status(body: &[u8], side_band: bool) -> Result<Report, VcsError> {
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

    #[cfg(feature = "https")]
    #[test]
    fn fetch_response_without_and_with_side_band() {
        let mut raw = pkt(&[b"NAK\n"]);
        raw.extend_from_slice(b"PACKdata");
        assert_eq!(pack_of(&raw).unwrap(), b"PACKdata");
        let banded = pkt(&[b"NAK\n", b"\x02progress", b"\x01PACK", b"\x01data", b""]);
        assert_eq!(pack_of(&banded).unwrap(), b"PACKdata");
        assert_eq!(pack_of(&pkt(&[b"NAK\n"])).unwrap(), b"");
        assert_eq!(pack_of(b"").unwrap(), b"");
        for (lines, message) in [
            (&[&b"NAK\n"[..], b"\x03boom\n"][..], "boom"),
            (&[b"NAK\n", b"\x01PACK", b"\x03boom\n"], "boom"),
            (&[b"ERR no such ref"], "no such ref"),
            (&[b"NAK\n", b"\x07?"], "unexpected data"),
        ] {
            let e = pack_of(&pkt(lines)).unwrap_err();
            assert!(e.to_string().contains(message), "{e}");
        }
        for cut in [&b"00"[..], b"zzzz", b"0002", b"0009ab"] {
            assert!(pack_of(cut).is_err(), "{cut:?}");
        }
    }

    #[cfg(feature = "https")]
    fn pack_of(body: &[u8]) -> Result<Vec<u8>, VcsError> {
        use std::io::Read;
        let mut r = PackReader::new(body);
        let mut out = Vec::new();
        let done = r.read_to_end(&mut out);
        assert_eq!(done.is_err(), r.error.is_some());
        r.error.map_or(Ok(out), Err)
    }
}
