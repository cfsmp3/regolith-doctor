//! A DEFLATE compressor (RFC 1951), for the support bundle's gzip member.
//!
//! The input is turned into literals and back-references by LZ77 over a
//! 32 KiB window, with hash chains and one step of lazy matching. The
//! symbols are cut into blocks, and each block is written with whichever
//! of its dynamic Huffman codes, the fixed codes or stored bytes is the
//! shortest. Dynamic codes are optimal for the block's symbol counts
//! within the 15-bit (and, for the code-length code, 7-bit) limit.
//!
//! Nothing depends on anything but the input: no clock, no randomness, no
//! threads, so the same input always gives the same bytes.

/// Largest distance of a back-reference.
const WINDOW: usize = 32 * 1024;
/// Shortest match DEFLATE can code.
const MIN_MATCH: usize = 3;
/// Longest match DEFLATE can code.
const MAX_MATCH: usize = 258;
/// Bits of the hash of three bytes that heads each chain.
const HASH_BITS: u32 = 15;
/// Most candidates looked at for one position.
const MAX_CHAIN: usize = 128;
/// A match this long is taken without looking further.
const NICE_MATCH: usize = 128;
/// A pending match this long is taken without trying the next position.
const LAZY_LIMIT: usize = 32;
/// Symbols per block.
const BLOCK_SYMBOLS: usize = 16 * 1024;
/// Largest stored block.
const MAX_STORED: usize = 65_535;
/// End of a chain.
const NONE: u32 = u32::MAX;

/// The end-of-block symbol.
const END_OF_BLOCK: usize = 256;
/// Literal/length symbols.
const LITLEN_SYMBOLS: usize = 286;
/// Distance symbols.
const DIST_SYMBOLS: usize = 30;

pub(crate) const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
pub(crate) const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
pub(crate) const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
pub(crate) const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
/// The order in which the code-length code's lengths are sent.
pub(crate) const CODE_LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// One LZ77 symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Literal(u8),
    Match { length: u16, distance: u16 },
}

/// The compressed form of `data`: a complete DEFLATE stream whose last
/// block carries the final flag.
pub fn compress(data: &[u8]) -> Vec<u8> {
    let tokens = Matcher::new(data).tokens();
    let mut bits = BitWriter::default();
    if tokens.is_empty() {
        write_block(&mut bits, &[], &[], true);
        return bits.finish();
    }
    let mut start = 0;
    let chunks: Vec<&[Token]> = tokens.chunks(BLOCK_SYMBOLS).collect();
    for (index, chunk) in chunks.iter().enumerate() {
        let covered: usize = chunk.iter().map(token_len).sum();
        write_block(
            &mut bits,
            chunk,
            &data[start..start + covered],
            index + 1 == chunks.len(),
        );
        start += covered;
    }
    bits.finish()
}

fn token_len(token: &Token) -> usize {
    match token {
        Token::Literal(_) => 1,
        Token::Match { length, .. } => usize::from(*length),
    }
}

/// LZ77 with hash chains: `head` holds the newest position of each hash,
/// `prev` the position before it with the same hash.
struct Matcher<'a> {
    data: &'a [u8],
    head: Vec<u32>,
    prev: Vec<u32>,
}

impl<'a> Matcher<'a> {
    fn new(data: &'a [u8]) -> Self {
        Matcher {
            data,
            head: vec![NONE; 1 << HASH_BITS],
            prev: vec![NONE; WINDOW],
        }
    }

    fn hash(&self, at: usize) -> usize {
        let d = self.data;
        let h = (u32::from(d[at]) << 10) ^ (u32::from(d[at + 1]) << 5) ^ u32::from(d[at + 2]);
        (h as usize) & ((1 << HASH_BITS) - 1)
    }

    fn insert(&mut self, at: usize) {
        if at + MIN_MATCH > self.data.len() {
            return;
        }
        let h = self.hash(at);
        self.prev[at % WINDOW] = self.head[h];
        // Positions fit: the data of one report is far below 4 GiB.
        self.head[h] = u32::try_from(at).unwrap_or(NONE);
    }

    /// The longest earlier match for the bytes at `at`, as (length,
    /// distance), when one of at least three bytes exists.
    fn longest(&self, at: usize) -> Option<(usize, usize)> {
        let max = MAX_MATCH.min(self.data.len() - at);
        if max < MIN_MATCH {
            return None;
        }
        let d = self.data;
        let mut best = (MIN_MATCH - 1, 0);
        let mut candidate = self.head[self.hash(at)];
        let mut chain = MAX_CHAIN;
        while candidate != NONE && chain > 0 {
            let from = candidate as usize;
            let distance = at - from;
            if distance > WINDOW {
                break;
            }
            if d[from + best.0] == d[at + best.0] {
                let length = d[from..from + max]
                    .iter()
                    .zip(&d[at..at + max])
                    .take_while(|(a, b)| a == b)
                    .count();
                if length > best.0 {
                    best = (length, distance);
                    if length >= max || length >= NICE_MATCH {
                        break;
                    }
                }
            }
            candidate = self.prev[from % WINDOW];
            chain -= 1;
        }
        (best.0 >= MIN_MATCH).then_some(best)
    }

    /// The whole input as symbols. A match found at one position is
    /// emitted only when the next position has no longer one.
    fn tokens(mut self) -> Vec<Token> {
        let n = self.data.len();
        let mut out = Vec::new();
        let mut pending: Option<(usize, usize)> = None;
        let mut at = 0;
        while at < n {
            let found = match pending {
                Some((length, _)) if length >= LAZY_LIMIT => None,
                _ => self.longest(at),
            };
            self.insert(at);
            match pending.take() {
                Some((length, distance)) if found.is_none_or(|(l, _)| l <= length) => {
                    out.push(match_token(length, distance));
                    let end = at - 1 + length;
                    for p in at + 1..end {
                        self.insert(p);
                    }
                    at = end;
                    continue;
                }
                Some(_) => {
                    out.push(Token::Literal(self.data[at - 1]));
                    pending = found;
                }
                None => match found {
                    Some(m) => pending = Some(m),
                    None => out.push(Token::Literal(self.data[at])),
                },
            }
            at += 1;
        }
        if let Some((length, distance)) = pending {
            out.push(match_token(length, distance));
        }
        out
    }
}

fn match_token(length: usize, distance: usize) -> Token {
    // Both are bounded by MAX_MATCH and WINDOW.
    Token::Match {
        length: length as u16,
        distance: distance as u16,
    }
}

/// The index of the largest base not above `value`.
fn code_index(bases: &[u16], value: u16) -> usize {
    bases.iter().rposition(|&b| b <= value).unwrap_or(0)
}

/// Bits, least significant first, as DEFLATE packs them.
#[derive(Default)]
struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    count: u32,
}

impl BitWriter {
    /// The low `bits` bits of `value`.
    fn put(&mut self, value: u32, bits: u32) {
        if bits == 0 {
            return;
        }
        self.acc |= u64::from(value & ((1u32 << bits) - 1)) << self.count;
        self.count += bits;
        while self.count >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.count -= 8;
        }
    }

    /// A Huffman code, which is sent most significant bit first.
    fn code(&mut self, code: u16, length: u8) {
        let reversed = (code.reverse_bits() >> (16 - u32::from(length))) as u32;
        self.put(reversed, u32::from(length));
    }

    /// Zero bits up to the next byte boundary.
    fn align(&mut self) {
        if self.count > 0 {
            self.put(0, 8 - self.count);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.align();
        self.out
    }
}

/// Code lengths for symbol counts `freqs`, none longer than `limit`:
/// optimal ones, by the package-merge algorithm. Every used symbol gets a
/// code; when fewer than two symbols are used, unused ones are given codes
/// too, so that every code is complete.
fn code_lengths(freqs: &[u32], limit: u32) -> Vec<u8> {
    let mut used: Vec<(u64, u16)> = freqs
        .iter()
        .enumerate()
        .filter(|(_, f)| **f > 0)
        .map(|(s, f)| (u64::from(*f), s as u16))
        .collect();
    let mut filler = 0u16;
    while used.len() < 2 {
        if !used.iter().any(|(_, s)| *s == filler) {
            used.push((1, filler));
        }
        filler += 1;
    }
    used.sort_unstable();
    let leaves: Vec<(u64, Vec<u16>)> = used.iter().map(|(w, s)| (*w, vec![*s])).collect();
    let mut list = leaves.clone();
    for _ in 1..limit {
        let packages: Vec<(u64, Vec<u16>)> = list
            .chunks_exact(2)
            .map(|pair| {
                let mut symbols = pair[0].1.clone();
                symbols.extend_from_slice(&pair[1].1);
                (pair[0].0 + pair[1].0, symbols)
            })
            .collect();
        let mut merged = Vec::with_capacity(leaves.len() + packages.len());
        let (mut a, mut b) = (leaves.iter().peekable(), packages.into_iter().peekable());
        loop {
            let take_leaf = match (a.peek(), b.peek()) {
                (Some(leaf), Some(package)) => leaf.0 <= package.0,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            if take_leaf {
                merged.extend(a.next().cloned());
            } else {
                merged.extend(b.next());
            }
        }
        list = merged;
    }
    let mut lengths = vec![0u8; freqs.len().max(usize::from(filler))];
    for (_, symbols) in list.iter().take(2 * used.len() - 2) {
        for s in symbols {
            lengths[usize::from(*s)] += 1;
        }
    }
    lengths
}

/// The canonical codes for `lengths` (RFC 1951, 3.2.2).
fn canonical_codes(lengths: &[u8]) -> Vec<u16> {
    let mut count = [0u16; 16];
    for &l in lengths {
        count[usize::from(l)] += 1;
    }
    count[0] = 0;
    let mut next = [0u16; 16];
    let mut code = 0u16;
    for bits in 1..16 {
        code = (code + count[bits - 1]) << 1;
        next[bits] = code;
    }
    lengths
        .iter()
        .map(|&l| {
            if l == 0 {
                return 0;
            }
            let c = next[usize::from(l)];
            next[usize::from(l)] += 1;
            c
        })
        .collect()
}

fn fixed_lengths() -> (Vec<u8>, Vec<u8>) {
    let mut litlen = vec![8u8; 288];
    litlen[144..256].fill(9);
    litlen[256..280].fill(7);
    (litlen, vec![5u8; DIST_SYMBOLS])
}

/// The run-length form of the code lengths of a dynamic block: symbols of
/// the code-length code, each with its extra bits.
fn run_lengths(lengths: &[u8]) -> Vec<(u8, u8)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lengths.len() {
        let value = lengths[i];
        let run = lengths[i..].iter().take_while(|&&l| l == value).count();
        let mut left = run;
        if value == 0 {
            while left >= 11 {
                let r = left.min(138);
                out.push((18, (r - 11) as u8));
                left -= r;
            }
            if left >= 3 {
                out.push((17, (left - 3) as u8));
                left = 0;
            }
        } else {
            out.push((value, 0));
            left -= 1;
            while left >= 3 {
                let r = left.min(6);
                out.push((16, (r - 3) as u8));
                left -= r;
            }
        }
        out.extend(std::iter::repeat_n((value, 0), left));
        i += run;
    }
    out
}

fn extra_bits(symbol: u8) -> u32 {
    match symbol {
        16 => 2,
        17 => 3,
        18 => 7,
        _ => 0,
    }
}

/// The dynamic header of a block: its code-length code and the run-length
/// coded lengths.
struct DynamicHeader {
    hlit: usize,
    hdist: usize,
    hclen: usize,
    cl_lengths: Vec<u8>,
    cl_codes: Vec<u16>,
    runs: Vec<(u8, u8)>,
}

impl DynamicHeader {
    fn new(litlen: &[u8], dist: &[u8]) -> Self {
        let last = |lengths: &[u8]| lengths.iter().rposition(|&l| l > 0).map_or(0, |p| p + 1);
        let hlit = last(litlen).max(257);
        let hdist = last(dist).max(1);
        let mut all = litlen[..hlit].to_vec();
        all.extend_from_slice(&dist[..hdist]);
        let runs = run_lengths(&all);
        let mut freqs = [0u32; 19];
        for (symbol, _) in &runs {
            freqs[usize::from(*symbol)] += 1;
        }
        let cl_lengths = code_lengths(&freqs, 7);
        let cl_codes = canonical_codes(&cl_lengths);
        let hclen = CODE_LENGTH_ORDER
            .iter()
            .rposition(|&s| cl_lengths[s] > 0)
            .map_or(0, |p| p + 1)
            .max(4);
        DynamicHeader {
            hlit,
            hdist,
            hclen,
            cl_lengths,
            cl_codes,
            runs,
        }
    }

    fn bits(&self) -> u64 {
        let runs: u64 = self
            .runs
            .iter()
            .map(|(s, _)| u64::from(self.cl_lengths[usize::from(*s)]) + u64::from(extra_bits(*s)))
            .sum();
        5 + 5 + 4 + 3 * self.hclen as u64 + runs
    }

    fn write(&self, bits: &mut BitWriter) {
        bits.put((self.hlit - 257) as u32, 5);
        bits.put((self.hdist - 1) as u32, 5);
        bits.put((self.hclen - 4) as u32, 4);
        for &s in &CODE_LENGTH_ORDER[..self.hclen] {
            bits.put(u32::from(self.cl_lengths[s]), 3);
        }
        for &(symbol, extra) in &self.runs {
            let s = usize::from(symbol);
            bits.code(self.cl_codes[s], self.cl_lengths[s]);
            bits.put(u32::from(extra), extra_bits(symbol));
        }
    }
}

/// The bits `tokens` take with the given code lengths, end of block
/// included.
fn coded_bits(tokens: &[Token], litlen: &[u8], dist: &[u8]) -> u64 {
    let mut total = u64::from(litlen[END_OF_BLOCK]);
    for token in tokens {
        total += match *token {
            Token::Literal(b) => u64::from(litlen[usize::from(b)]),
            Token::Match { length, distance } => {
                let l = code_index(&LENGTH_BASE, length);
                let d = code_index(&DIST_BASE, distance);
                u64::from(litlen[257 + l])
                    + u64::from(LENGTH_EXTRA[l])
                    + u64::from(dist[d])
                    + u64::from(DIST_EXTRA[d])
            }
        };
    }
    total
}

fn write_tokens(bits: &mut BitWriter, tokens: &[Token], litlen: &[u8], dist: &[u8]) {
    let litlen_codes = canonical_codes(litlen);
    let dist_codes = canonical_codes(dist);
    for token in tokens {
        match *token {
            Token::Literal(b) => {
                let s = usize::from(b);
                bits.code(litlen_codes[s], litlen[s]);
            }
            Token::Match { length, distance } => {
                let l = code_index(&LENGTH_BASE, length);
                bits.code(litlen_codes[257 + l], litlen[257 + l]);
                bits.put(
                    u32::from(length - LENGTH_BASE[l]),
                    u32::from(LENGTH_EXTRA[l]),
                );
                let d = code_index(&DIST_BASE, distance);
                bits.code(dist_codes[d], dist[d]);
                bits.put(u32::from(distance - DIST_BASE[d]), u32::from(DIST_EXTRA[d]));
            }
        }
    }
    bits.code(litlen_codes[END_OF_BLOCK], litlen[END_OF_BLOCK]);
}

/// One block of `tokens`, which stand for the bytes `raw`, in its
/// shortest form.
fn write_block(bits: &mut BitWriter, tokens: &[Token], raw: &[u8], last: bool) {
    let mut litlen_freqs = [0u32; LITLEN_SYMBOLS];
    let mut dist_freqs = [0u32; DIST_SYMBOLS];
    litlen_freqs[END_OF_BLOCK] = 1;
    for token in tokens {
        match *token {
            Token::Literal(b) => litlen_freqs[usize::from(b)] += 1,
            Token::Match { length, distance } => {
                litlen_freqs[257 + code_index(&LENGTH_BASE, length)] += 1;
                dist_freqs[code_index(&DIST_BASE, distance)] += 1;
            }
        }
    }
    let dyn_litlen = code_lengths(&litlen_freqs, 15);
    let dyn_dist = code_lengths(&dist_freqs, 15);
    let header = DynamicHeader::new(&dyn_litlen, &dyn_dist);
    let dynamic = 3 + header.bits() + coded_bits(tokens, &dyn_litlen, &dyn_dist);
    let (fixed_litlen, fixed_dist) = fixed_lengths();
    let fixed = 3 + coded_bits(tokens, &fixed_litlen, &fixed_dist);
    let pieces = raw.len().div_ceil(MAX_STORED).max(1) as u64;
    let stored = pieces * (3 + 7 + 32) + 8 * raw.len() as u64;
    let final_bit = u32::from(last);
    if !raw.is_empty() && stored < dynamic.min(fixed) {
        let count = raw.chunks(MAX_STORED).count();
        for (index, piece) in raw.chunks(MAX_STORED).enumerate() {
            bits.put(u32::from(last && index + 1 == count), 1);
            bits.put(0, 2);
            bits.align();
            let len = piece.len() as u16;
            bits.put(u32::from(len), 16);
            bits.put(u32::from(!len), 16);
            for &b in piece {
                bits.put(u32::from(b), 8);
            }
        }
    } else if fixed <= dynamic {
        bits.put(final_bit, 1);
        bits.put(1, 2);
        write_tokens(bits, tokens, &fixed_litlen, &fixed_dist);
    } else {
        bits.put(final_bit, 1);
        bits.put(2, 2);
        header.write(bits);
        write_tokens(bits, tokens, &dyn_litlen, &dyn_dist);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A plain inflater (RFC 1951), to check the compressor's output.
    pub(crate) fn inflate(data: &[u8]) -> Vec<u8> {
        struct Reader<'a> {
            data: &'a [u8],
            pos: usize,
            bit: u32,
        }
        impl Reader<'_> {
            fn bit(&mut self) -> u32 {
                let b = u32::from(self.data[self.pos] >> self.bit) & 1;
                self.bit += 1;
                if self.bit == 8 {
                    self.bit = 0;
                    self.pos += 1;
                }
                b
            }
            fn bits(&mut self, n: u32) -> u32 {
                (0..n).fold(0, |acc, i| acc | (self.bit() << i))
            }
            fn symbol(&mut self, table: &HashMap<(u8, u16), usize>) -> usize {
                let (mut code, mut len) = (0u16, 0u8);
                loop {
                    code = (code << 1) | self.bit() as u16;
                    len += 1;
                    if let Some(&s) = table.get(&(len, code)) {
                        return s;
                    }
                    assert!(len < 16, "no such code");
                }
            }
        }
        fn table(lengths: &[u8]) -> HashMap<(u8, u16), usize> {
            let codes = canonical_codes(lengths);
            (0..lengths.len())
                .filter(|&s| lengths[s] > 0)
                .map(|s| ((lengths[s], codes[s]), s))
                .collect()
        }
        let mut r = Reader {
            data,
            pos: 0,
            bit: 0,
        };
        let mut out: Vec<u8> = Vec::new();
        loop {
            let last = r.bit();
            let kind = r.bits(2);
            let (litlen, dist) = match kind {
                0 => {
                    // Stored bytes start at the next byte boundary.
                    r.pos += usize::from(r.bit != 0);
                    r.bit = 0;
                    let len = usize::from(u16::from_le_bytes([data[r.pos], data[r.pos + 1]]));
                    let nlen = u16::from_le_bytes([data[r.pos + 2], data[r.pos + 3]]);
                    assert_eq!(!(len as u16), nlen);
                    out.extend_from_slice(&data[r.pos + 4..r.pos + 4 + len]);
                    r.pos += 4 + len;
                    if last == 1 {
                        return out;
                    }
                    continue;
                }
                1 => fixed_lengths(),
                _ => {
                    assert_eq!(kind, 2, "reserved block type");
                    let hlit = r.bits(5) as usize + 257;
                    let hdist = r.bits(5) as usize + 1;
                    let hclen = r.bits(4) as usize + 4;
                    let mut cl = [0u8; 19];
                    for &s in &CODE_LENGTH_ORDER[..hclen] {
                        cl[s] = r.bits(3) as u8;
                    }
                    let cl_table = table(&cl);
                    let mut lengths = Vec::new();
                    while lengths.len() < hlit + hdist {
                        match r.symbol(&cl_table) {
                            s @ 0..=15 => lengths.push(s as u8),
                            16 => {
                                let prev = *lengths.last().unwrap();
                                let n = 3 + r.bits(2);
                                lengths.extend((0..n).map(|_| prev));
                            }
                            17 => lengths.extend((0..3 + r.bits(3)).map(|_| 0)),
                            _ => lengths.extend((0..11 + r.bits(7)).map(|_| 0)),
                        }
                    }
                    (lengths[..hlit].to_vec(), lengths[hlit..].to_vec())
                }
            };
            let (lt, dt) = (table(&litlen), table(&dist));
            loop {
                let s = r.symbol(&lt);
                if s < 256 {
                    out.push(s as u8);
                } else if s == 256 {
                    break;
                } else {
                    let l = s - 257;
                    let length =
                        usize::from(LENGTH_BASE[l]) + r.bits(u32::from(LENGTH_EXTRA[l])) as usize;
                    let d = r.symbol(&dt);
                    let distance =
                        usize::from(DIST_BASE[d]) + r.bits(u32::from(DIST_EXTRA[d])) as usize;
                    let from = out.len() - distance;
                    for i in 0..length {
                        out.push(out[from + i]);
                    }
                }
            }
            if last == 1 {
                return out;
            }
        }
    }

    fn sample(n: usize) -> Vec<u8> {
        // Text-like data with repeats at every distance, and a little
        // noise from a fixed generator.
        let mut out = Vec::new();
        let mut state = 0x2545_f491_u32;
        let words = [
            "bindsym",
            "$mod+Shift+",
            "exec",
            "workspace",
            "--- ",
            "/usr/share/regolith/",
            "i3xrocks",
            "\n",
            " ",
            "gaps inner 5",
            "wm.bar.",
            "trayoutput",
            "{\"status\": \"ok\"}",
        ];
        while out.len() < n {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            if state % 7 == 0 {
                out.push((state >> 8) as u8);
            } else {
                out.extend_from_slice(words[(state as usize >> 4) % words.len()].as_bytes());
            }
        }
        out.truncate(n);
        out
    }

    #[test]
    fn round_trips() {
        for data in [
            Vec::new(),
            b"a".to_vec(),
            b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_vec(),
            (0..=255u8).collect(),
            vec![0u8; 100_000],
            // More symbols than one block holds: several compressed blocks.
            sample(400_000),
        ] {
            let packed = compress(&data);
            assert_eq!(inflate(&packed), data, "{} bytes", data.len());
        }
    }

    #[test]
    fn incompressible_data_is_stored() {
        let mut state = 1u32;
        let noise: Vec<u8> = (0..70_000)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (state >> 16) as u8
            })
            .collect();
        let packed = compress(&noise);
        assert_eq!(inflate(&packed), noise);
        // One stored block per block of symbols, five bytes each.
        let blocks = noise.len().div_ceil(BLOCK_SYMBOLS);
        assert!(
            packed.len() <= noise.len() + 5 * blocks + 1,
            "{}",
            packed.len()
        );
    }

    #[test]
    fn compresses_text_well_and_deterministically() {
        let data = sample(100_000);
        let packed = compress(&data);
        assert!(packed.len() * 3 < data.len(), "{}", packed.len());
        assert_eq!(packed, compress(&data));
    }

    #[test]
    fn code_lengths_respect_the_limit_and_are_complete() {
        // Fibonacci counts would need codes longer than 15 bits.
        let mut freqs = vec![0u32; 40];
        let (mut a, mut b) = (1u32, 1u32);
        for f in freqs.iter_mut().take(30) {
            *f = a;
            (a, b) = (b, a.saturating_add(b));
        }
        let lengths = code_lengths(&freqs, 15);
        assert!(lengths.iter().all(|&l| l <= 15));
        let kraft: f64 = lengths
            .iter()
            .filter(|&&l| l > 0)
            .map(|&l| 2f64.powi(-i32::from(l)))
            .sum();
        assert!((kraft - 1.0).abs() < 1e-12);
        // One used symbol still gives a complete code of two.
        assert_eq!(code_lengths(&[0, 0, 5], 7), vec![1, 0, 1]);
        assert_eq!(code_lengths(&[0, 0, 0], 7), vec![1, 1, 0]);
    }
}
