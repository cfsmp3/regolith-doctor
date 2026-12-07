//! A gzip reader (RFC 1952) with its DEFLATE decoder (RFC 1951), for the
//! repository metadata dnf keeps in its cache.
//!
//! The decoder follows the canonical-code walk of zlib's `puff`: codes are
//! read bit by bit against the count of codes of each length, so no table
//! is built beyond the counts and the sorted symbols. Every input is
//! untrusted: a malformed stream is an error, never a panic, and the
//! output stops at a limit the caller sets.

use crate::archive::crc32;
use crate::deflate::{CODE_LENGTH_ORDER, DIST_BASE, DIST_EXTRA, LENGTH_BASE, LENGTH_EXTRA};

/// The longest code DEFLATE allows.
const MAX_BITS: usize = 15;

/// Why a gzip file cannot be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InflateError {
    /// The data does not start with a gzip member header using DEFLATE.
    #[error("not a gzip file")]
    NotGzip,
    /// The data ends before the stream does.
    #[error("the compressed data ends early")]
    Truncated,
    /// The stream breaks a rule of the format.
    #[error("the compressed data is corrupt: {0}")]
    Corrupt(&'static str),
    /// The output would be longer than the caller's limit.
    #[error("the data is larger than {0} bytes once uncompressed")]
    TooLarge(usize),
}

/// The bytes of every member of a gzip file, joined, or an error. Each
/// member's CRC-32 and length are checked; the output may not grow past
/// `limit` bytes.
pub fn gunzip(data: &[u8], limit: usize) -> Result<Vec<u8>, InflateError> {
    let mut out = Vec::new();
    let mut at = 0;
    loop {
        let start = out.len();
        at = member_header(data, at)?;
        let mut bits = Bits::new(data, at);
        inflate_into(&mut bits, &mut out, limit)?;
        at = bits.byte_end();
        let trailer = data.get(at..at + 8).ok_or(InflateError::Truncated)?;
        let crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
        let size = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
        if crc32(&out[start..]) != crc {
            return Err(InflateError::Corrupt("CRC-32 mismatch"));
        }
        if (out.len() - start) as u32 != size {
            return Err(InflateError::Corrupt("length mismatch"));
        }
        at += 8;
        // Another member may follow; trailing zero bytes (padding some
        // writers add) end the file.
        if data[at..].iter().all(|&b| b == 0) {
            return Ok(out);
        }
    }
}

/// Skips one member header starting at `at`; returns where the DEFLATE
/// stream begins.
fn member_header(data: &[u8], at: usize) -> Result<usize, InflateError> {
    let header = data.get(at..at + 10).ok_or(InflateError::NotGzip)?;
    if header[0] != 0x1f || header[1] != 0x8b || header[2] != 8 {
        return Err(InflateError::NotGzip);
    }
    let flags = header[3];
    if flags & 0xe0 != 0 {
        return Err(InflateError::Corrupt("reserved header flags"));
    }
    let mut at = at + 10;
    if flags & 0x04 != 0 {
        let len = data.get(at..at + 2).ok_or(InflateError::Truncated)?;
        at += 2 + usize::from(u16::from_le_bytes([len[0], len[1]]));
    }
    for flag in [0x08, 0x10] {
        if flags & flag != 0 {
            let end = data
                .get(at..)
                .and_then(|rest| rest.iter().position(|&b| b == 0))
                .ok_or(InflateError::Truncated)?;
            at += end + 1;
        }
    }
    if flags & 0x02 != 0 {
        at += 2;
    }
    if at > data.len() {
        return Err(InflateError::Truncated);
    }
    Ok(at)
}

/// The input, read least significant bit first.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u32,
    count: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        Bits {
            data,
            pos,
            buf: 0,
            count: 0,
        }
    }

    /// The next `n` bits (at most 16) as a number.
    fn take(&mut self, n: u32) -> Result<u32, InflateError> {
        while self.count < n {
            let byte = *self.data.get(self.pos).ok_or(InflateError::Truncated)?;
            self.pos += 1;
            self.buf |= u32::from(byte) << self.count;
            self.count += 8;
        }
        let value = self.buf & ((1u32 << n) - 1);
        self.buf >>= n;
        self.count -= n;
        Ok(value)
    }

    /// Drops the bits left of the current byte.
    fn align(&mut self) {
        self.buf = 0;
        self.count = 0;
    }

    /// The offset of the first byte not yet consumed.
    fn byte_end(&self) -> usize {
        self.pos
    }
}

/// A canonical Huffman code: how many codes each length has, and the
/// symbols ordered by code.
struct Code {
    counts: [u16; MAX_BITS + 1],
    symbols: Vec<u16>,
}

/// Which incomplete codes a block may use.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Incomplete {
    /// None: the code-length code must be complete.
    Refused,
    /// A code with one symbol or none, as an encoder writes for a block
    /// with a single distance or literal.
    SingleCode,
    /// Any: the fixed distance code has 30 of its 32 five-bit codes.
    Allowed,
}

impl Code {
    /// The code of a list of code lengths. An over-subscribed set is an
    /// error, and so is an incomplete one unless `incomplete` allows it.
    fn new(lengths: &[u8], incomplete: Incomplete) -> Result<Code, InflateError> {
        let mut counts = [0u16; MAX_BITS + 1];
        for &length in lengths {
            counts[usize::from(length)] += 1;
        }
        let used = lengths.len() - usize::from(counts[0]);
        let mut left: i32 = 1;
        for &count in &counts[1..] {
            left <<= 1;
            left -= i32::from(count);
            if left < 0 {
                return Err(InflateError::Corrupt("over-subscribed code"));
            }
        }
        let tolerated = match incomplete {
            Incomplete::Refused => false,
            Incomplete::SingleCode => used <= 1,
            Incomplete::Allowed => true,
        };
        if left > 0 && !tolerated {
            return Err(InflateError::Corrupt("incomplete code"));
        }
        let mut offsets = [0u16; MAX_BITS + 2];
        for length in 1..=MAX_BITS {
            offsets[length + 1] = offsets[length] + counts[length];
        }
        let mut symbols = vec![0u16; used];
        for (symbol, &length) in lengths.iter().enumerate() {
            if length != 0 {
                let slot = &mut offsets[usize::from(length)];
                symbols[usize::from(*slot)] = symbol as u16;
                *slot += 1;
            }
        }
        Ok(Code { counts, symbols })
    }

    /// Reads one symbol.
    fn decode(&self, bits: &mut Bits<'_>) -> Result<u16, InflateError> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for &count in &self.counts[1..] {
            code |= bits.take(1)? as i32;
            let count = i32::from(count);
            if code - first < count {
                let at = (index + code - first) as usize;
                return self
                    .symbols
                    .get(at)
                    .copied()
                    .ok_or(InflateError::Corrupt("bad code"));
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err(InflateError::Corrupt("bad code"))
    }
}

/// Decodes one DEFLATE stream from `bits`, appending to `out`.
fn inflate_into(bits: &mut Bits<'_>, out: &mut Vec<u8>, limit: usize) -> Result<(), InflateError> {
    loop {
        let last = bits.take(1)? == 1;
        match bits.take(2)? {
            0 => stored(bits, out, limit)?,
            1 => {
                let (litlen, dist) = fixed_codes()?;
                codes(bits, out, limit, &litlen, &dist)?;
            }
            2 => {
                let (litlen, dist) = dynamic_codes(bits)?;
                codes(bits, out, limit, &litlen, &dist)?;
            }
            _ => return Err(InflateError::Corrupt("reserved block type")),
        }
        if last {
            return Ok(());
        }
    }
}

fn stored(bits: &mut Bits<'_>, out: &mut Vec<u8>, limit: usize) -> Result<(), InflateError> {
    bits.align();
    let at = bits.pos;
    let header = bits.data.get(at..at + 4).ok_or(InflateError::Truncated)?;
    let len = u16::from_le_bytes([header[0], header[1]]);
    let nlen = u16::from_le_bytes([header[2], header[3]]);
    if len != !nlen {
        return Err(InflateError::Corrupt("stored length check"));
    }
    let len = usize::from(len);
    let body = bits
        .data
        .get(at + 4..at + 4 + len)
        .ok_or(InflateError::Truncated)?;
    if out.len() + len > limit {
        return Err(InflateError::TooLarge(limit));
    }
    out.extend_from_slice(body);
    bits.pos = at + 4 + len;
    Ok(())
}

fn fixed_codes() -> Result<(Code, Code), InflateError> {
    let mut litlen = [8u8; 288];
    litlen[144..256].fill(9);
    litlen[256..280].fill(7);
    Ok((
        Code::new(&litlen, Incomplete::Refused)?,
        Code::new(&[5u8; 30], Incomplete::Allowed)?,
    ))
}

fn dynamic_codes(bits: &mut Bits<'_>) -> Result<(Code, Code), InflateError> {
    let nlen = bits.take(5)? as usize + 257;
    let ndist = bits.take(5)? as usize + 1;
    let ncode = bits.take(4)? as usize + 4;
    if nlen > 286 || ndist > 30 {
        return Err(InflateError::Corrupt("too many length or distance codes"));
    }
    let mut code_lengths = [0u8; 19];
    for &symbol in &CODE_LENGTH_ORDER[..ncode] {
        code_lengths[symbol] = bits.take(3)? as u8;
    }
    let lencode = Code::new(&code_lengths, Incomplete::Refused)?;
    let mut lengths = Vec::with_capacity(nlen + ndist);
    while lengths.len() < nlen + ndist {
        let symbol = lencode.decode(bits)?;
        let (value, repeat) = match symbol {
            0..=15 => (symbol as u8, 1),
            16 => {
                let previous = *lengths
                    .last()
                    .ok_or(InflateError::Corrupt("repeat with no previous length"))?;
                (previous, 3 + bits.take(2)?)
            }
            17 => (0, 3 + bits.take(3)?),
            _ => (0, 11 + bits.take(7)?),
        };
        if lengths.len() + repeat as usize > nlen + ndist {
            return Err(InflateError::Corrupt("too many lengths"));
        }
        lengths.extend(std::iter::repeat_n(value, repeat as usize));
    }
    if lengths[256] == 0 {
        return Err(InflateError::Corrupt("no end-of-block code"));
    }
    Ok((
        Code::new(&lengths[..nlen], Incomplete::SingleCode)?,
        Code::new(&lengths[nlen..], Incomplete::SingleCode)?,
    ))
}

fn codes(
    bits: &mut Bits<'_>,
    out: &mut Vec<u8>,
    limit: usize,
    litlen: &Code,
    dist: &Code,
) -> Result<(), InflateError> {
    loop {
        let symbol = usize::from(litlen.decode(bits)?);
        match symbol {
            0..=255 => {
                if out.len() >= limit {
                    return Err(InflateError::TooLarge(limit));
                }
                out.push(symbol as u8);
            }
            256 => return Ok(()),
            _ => {
                let index = symbol - 257;
                let (Some(&base), Some(&extra)) = (LENGTH_BASE.get(index), LENGTH_EXTRA.get(index))
                else {
                    return Err(InflateError::Corrupt("bad length symbol"));
                };
                let length = usize::from(base) + bits.take(u32::from(extra))? as usize;
                let index = usize::from(dist.decode(bits)?);
                let (Some(&base), Some(&extra)) = (DIST_BASE.get(index), DIST_EXTRA.get(index))
                else {
                    return Err(InflateError::Corrupt("bad distance symbol"));
                };
                let distance = usize::from(base) + bits.take(u32::from(extra))? as usize;
                if distance > out.len() {
                    return Err(InflateError::Corrupt("distance too far back"));
                }
                if out.len() + length > limit {
                    return Err(InflateError::TooLarge(limit));
                }
                let from = out.len() - distance;
                for i in 0..length {
                    let byte = out[from + i];
                    out.push(byte);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::gzip;

    fn text(n: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut i = 0u32;
        while out.len() < n {
            out.extend_from_slice(
                format!("<package type=\"rpm\"><name>regolith-look-{i}</name></package>\n")
                    .as_bytes(),
            );
            i = i.wrapping_mul(1_103_515_245).wrapping_add(12_345) % 977;
        }
        out.truncate(n);
        out
    }

    #[test]
    fn reads_back_what_the_compressor_wrote() {
        for n in [0, 1, 100, 70_000, 300_000] {
            let data = text(n);
            assert_eq!(gunzip(&gzip(&data), usize::MAX).unwrap(), data, "{n}");
        }
    }

    #[test]
    fn reads_stored_and_fixed_blocks() {
        // "abc" as a stored block, then as a fixed-code block (made by
        // hand: BFINAL=1, BTYPE=01, literals 'a' 'b' 'c', end of block).
        let stored = [0x01, 0x03, 0x00, 0xfc, 0xff, b'a', b'b', b'c'];
        let fixed = [0x4b, 0x4c, 0x4a, 0x06, 0x00];
        for stream in [&stored[..], &fixed[..]] {
            let mut file = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
            file.extend_from_slice(stream);
            file.extend_from_slice(&crc32(b"abc").to_le_bytes());
            file.extend_from_slice(&3u32.to_le_bytes());
            assert_eq!(gunzip(&file, 100).unwrap(), b"abc");
        }
    }

    #[test]
    fn joins_members_and_skips_header_fields() {
        let mut file = gzip(b"one ");
        // A member with a name and a comment.
        let mut named = gzip(b"two");
        named[3] = 0x08 | 0x10;
        named.splice(10..10, b"f.xml\0c\0".iter().copied());
        file.extend_from_slice(&named);
        file.extend_from_slice(&[0, 0, 0]);
        assert_eq!(gunzip(&file, 100).unwrap(), b"one two");
    }

    #[test]
    fn refuses_bad_input_without_panicking() {
        let good = gzip(&text(5_000));
        assert_eq!(gunzip(b"plain text", 100), Err(InflateError::NotGzip));
        assert_eq!(
            gunzip(&good[..good.len() / 2], usize::MAX),
            Err(InflateError::Truncated)
        );
        assert_eq!(gunzip(&good, 1_000), Err(InflateError::TooLarge(1_000)));
        let mut bad_crc = good.clone();
        let n = bad_crc.len();
        bad_crc[n - 8] ^= 1;
        assert!(matches!(
            gunzip(&bad_crc, usize::MAX),
            Err(InflateError::Corrupt(_))
        ));
        // Every single-byte corruption of the stream is an error or some
        // output, never a panic.
        for at in 10..good.len().min(400) {
            let mut broken = good.clone();
            broken[at] ^= 0x5a;
            let _ = gunzip(&broken, 1 << 20);
        }
    }
}
