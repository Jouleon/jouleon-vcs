//! Git pkt-line framing (protocol v0/v1): every line is prefixed by its length as four hex
//! digits including the prefix; `0000` is a flush packet. Reference:
//! `Documentation/gitprotocol-common.txt` of Git.

use crate::VcsError;

/// Largest payload of one pkt-line (65520 bytes total minus the 4-byte length).
pub const MAX_PAYLOAD: usize = 65516;

/// Appends one data pkt-line with `payload`.
pub fn write(out: &mut Vec<u8>, payload: &[u8]) {
    debug_assert!(payload.len() <= MAX_PAYLOAD);
    out.extend_from_slice(format!("{:04x}", payload.len() + 4).as_bytes());
    out.extend_from_slice(payload);
}

/// Appends a flush packet `0000`.
pub fn flush(out: &mut Vec<u8>) {
    out.extend_from_slice(b"0000");
}

/// One packet read from a stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packet<'a> {
    /// `0000`.
    Flush,
    /// A data line (without the length prefix).
    Data(&'a [u8]),
}

/// Reads pkt-lines from a byte slice.
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    /// A reader over `buf`.
    pub fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    /// The bytes after the last packet read (e.g. a raw pack after the negotiation).
    pub fn rest(&self) -> &'a [u8] {
        &self.buf[self.pos..]
    }

    /// The next packet; `None` at the end of the input.
    ///
    /// # Errors
    ///
    /// [`VcsError::Protocol`] for a malformed length or a truncated packet.
    pub fn next_packet(&mut self) -> Result<Option<Packet<'a>>, VcsError> {
        if self.pos >= self.buf.len() {
            return Ok(None);
        }
        let head = self
            .buf
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| VcsError::Protocol("truncated pkt-line length".into()))?;
        let len = std::str::from_utf8(head)
            .ok()
            .and_then(|s| usize::from_str_radix(s, 16).ok())
            .ok_or_else(|| {
                VcsError::Protocol(format!(
                    "bad pkt-line length {:?}",
                    String::from_utf8_lossy(head)
                ))
            })?;
        self.pos += 4;
        match len {
            0 => Ok(Some(Packet::Flush)),
            // 0001 (delim) and 0002 (response end) are protocol v2 only; treat as flush.
            1 | 2 => Ok(Some(Packet::Flush)),
            3 => Err(VcsError::Protocol("bad pkt-line length 3".into())),
            n => {
                let end = self.pos + n - 4;
                let data = self
                    .buf
                    .get(self.pos..end)
                    .ok_or_else(|| VcsError::Protocol("truncated pkt-line".into()))?;
                self.pos = end;
                Ok(Some(Packet::Data(data)))
            }
        }
    }
}

/// `line` without one trailing `\n`.
pub fn trim_lf(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\n").unwrap_or(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut out = Vec::new();
        write(&mut out, b"want abc\n");
        flush(&mut out);
        out.extend_from_slice(b"PACKxyz");
        assert_eq!(&out[..13], b"000dwant abc\n");
        let mut r = Reader::new(&out);
        assert_eq!(r.next_packet().unwrap(), Some(Packet::Data(b"want abc\n")));
        assert_eq!(r.next_packet().unwrap(), Some(Packet::Flush));
        assert_eq!(r.rest(), b"PACKxyz");
    }

    #[test]
    fn malformed_input_is_an_error() {
        for bad in [&b"00"[..], b"zzzz", b"0003", b"0010abc"] {
            let mut r = Reader::new(bad);
            assert!(r.next_packet().is_err(), "{bad:?}");
        }
    }
}
