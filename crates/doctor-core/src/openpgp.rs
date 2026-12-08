//! Just enough OpenPGP (RFC 4880) to read apt keyrings: primary public
//! keys, their version 4 fingerprints and the expiry set by their newest
//! self-signature.
//!
//! A keyring is either binary packets or ASCII armour; which one is decided
//! from the contents or from the file name, in the ways apt versions differ
//! on (see [`Encoding`]). Only version 4 primary keys are reported.
//! Signatures are not verified, and subkeys and revocations are not looked
//! at.
//!
//! SHA-1 is implemented here rather than taken from a crate: it is only
//! used to compute fingerprints, and the doctor keeps its dependencies few.

/// A primary public key found in a keyring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey {
    /// The version 4 fingerprint: 40 upper-case hexadecimal digits.
    pub fingerprint: String,
    /// Creation time, seconds since the Unix epoch.
    pub created: u64,
    /// Expiry time from the newest self-signature, seconds since the Unix
    /// epoch; `None` when the key does not expire.
    pub expires: Option<u64>,
}

impl PublicKey {
    /// Whether the key has expired at `now` (seconds since the Unix epoch).
    pub fn is_expired(&self, now: u64) -> bool {
        self.expires.is_some_and(|t| t <= now)
    }
}

const ARMOR_BEGIN: &str = "-----BEGIN PGP PUBLIC KEY BLOCK-----";
const ARMOR_END: &str = "-----END PGP PUBLIC KEY BLOCK-----";

/// Reads every key of a keyring, armoured or binary.
pub fn read_keyring(bytes: &[u8]) -> Vec<PublicKey> {
    let text = String::from_utf8_lossy(bytes);
    if text.contains(ARMOR_BEGIN) {
        read_armored(&text)
    } else {
        read_packets(bytes)
    }
}

/// How a keyring file's encoding is told: binary packets or ASCII armour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// From the contents, whatever the file is called.
    ByContents,
    /// From the file name: a name ending in `.asc` holds armour, any other
    /// name binary packets. A file holding the other encoding yields no
    /// keys.
    ByName,
    /// From the file name for the two known extensions only: `.asc` holds
    /// armour and `.gpg` binary packets, while any other name may hold
    /// either and is read by contents.
    ByKnownExtension,
}

/// Reads every key of the keyring file `name`, telling its encoding as
/// `encoding` says.
pub fn read_keyring_file(name: &str, bytes: &[u8], encoding: Encoding) -> Vec<PublicKey> {
    let armored = || read_armored(&String::from_utf8_lossy(bytes));
    match encoding {
        Encoding::ByContents => read_keyring(bytes),
        Encoding::ByName | Encoding::ByKnownExtension if name.ends_with(".asc") => armored(),
        Encoding::ByName => read_packets(bytes),
        Encoding::ByKnownExtension if name.ends_with(".gpg") => read_packets(bytes),
        Encoding::ByKnownExtension => read_keyring(bytes),
    }
}

/// Reads every key of every armoured public key block in `text`.
pub fn read_armored(text: &str) -> Vec<PublicKey> {
    dearmor(text)
        .iter()
        .flat_map(|data| read_packets(data))
        .collect()
}

/// Decodes every armoured public key block. Blocks whose base64 is broken
/// are left out.
fn dearmor(text: &str) -> Vec<Vec<u8>> {
    let mut blocks = Vec::new();
    let mut lines = text.lines().map(str::trim);
    while lines.by_ref().any(|l| l == ARMOR_BEGIN) {
        let mut body = String::new();
        let mut in_headers = true;
        for line in lines.by_ref() {
            if line.starts_with(ARMOR_END) {
                break;
            }
            if in_headers {
                if line.is_empty() {
                    in_headers = false;
                    continue;
                }
                if line.contains(':') {
                    continue;
                }
                in_headers = false;
            }
            if line.starts_with('=') {
                // The CRC-24 line ends the body.
                for rest in lines.by_ref() {
                    if rest.starts_with(ARMOR_END) {
                        break;
                    }
                }
                break;
            }
            body.push_str(line);
        }
        if let Some(data) = base64_decode(&body) {
            blocks.push(data);
        }
    }
    blocks
}

/// Decodes standard base64, ignoring whitespace. `None` on any other
/// character outside the alphabet.
fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut acc = 0u32;
    let mut bits = 0;
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// One packet: its tag and body.
struct Packet<'a> {
    tag: u8,
    body: &'a [u8],
}

/// Splits binary data into packets, stopping at the first malformed one.
fn packets(data: &[u8]) -> Vec<Packet<'_>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let Some((tag, start, len)) = packet_header(&data[pos..]) else {
            break;
        };
        let start = pos + start;
        let Some(end) = start.checked_add(len).filter(|&e| e <= data.len()) else {
            break;
        };
        out.push(Packet {
            tag,
            body: &data[start..end],
        });
        pos = end;
    }
    out
}

/// Parses a packet header: `(tag, header length, body length)`.
fn packet_header(data: &[u8]) -> Option<(u8, usize, usize)> {
    let first = *data.first()?;
    if first & 0x80 == 0 {
        return None;
    }
    if first & 0x40 != 0 {
        // New format.
        let tag = first & 0x3f;
        let l0 = usize::from(*data.get(1)?);
        match l0 {
            0..=191 => Some((tag, 2, l0)),
            192..=223 => Some((tag, 3, ((l0 - 192) << 8) + usize::from(*data.get(2)?) + 192)),
            255 => Some((tag, 6, be32(data.get(2..6)?) as usize)),
            // Partial body lengths are not used for key material.
            _ => None,
        }
    } else {
        let tag = (first >> 2) & 0x0f;
        match first & 0x03 {
            0 => Some((tag, 2, usize::from(*data.get(1)?))),
            1 => Some((tag, 3, usize::from(be16(data.get(1..3)?)))),
            2 => Some((tag, 5, be32(data.get(1..5)?) as usize)),
            _ => Some((tag, 1, data.len() - 1)),
        }
    }
}

fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

const TAG_SIGNATURE: u8 = 2;
const TAG_PUBLIC_KEY: u8 = 6;
const TAG_USER_ID: u8 = 13;
const TAG_PUBLIC_SUBKEY: u8 = 14;
const TAG_USER_ATTRIBUTE: u8 = 17;

/// What a self-signature says.
struct SelfSignature {
    created: u64,
    /// Key expiration time: seconds after key creation; 0 or `None` means
    /// never.
    key_expiry: Option<u64>,
}

/// A primary key being assembled from its packets.
struct KeyBuilder {
    fingerprint: [u8; 20],
    created: u64,
    newest: Option<SelfSignature>,
}

impl KeyBuilder {
    fn finish(self) -> PublicKey {
        let expires = self
            .newest
            .and_then(|s| s.key_expiry)
            .filter(|&secs| secs > 0)
            .map(|secs| self.created + secs);
        PublicKey {
            fingerprint: self
                .fingerprint
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect(),
            created: self.created,
            expires,
        }
    }
}

/// Reads every version 4 primary key from binary packets.
pub fn read_packets(data: &[u8]) -> Vec<PublicKey> {
    let mut keys = Vec::new();
    // The key whose packets are being read; `None` before the first key and
    // inside a key that is not reported (not version 4), whose signatures
    // are skipped alike.
    let mut current: Option<KeyBuilder> = None;
    let mut in_subkey = false;
    for packet in packets(data) {
        match packet.tag {
            TAG_PUBLIC_KEY => {
                keys.extend(current.take().map(KeyBuilder::finish));
                current = v4_key(packet.body);
                in_subkey = false;
            }
            TAG_PUBLIC_SUBKEY => in_subkey = true,
            TAG_USER_ID | TAG_USER_ATTRIBUTE => in_subkey = false,
            TAG_SIGNATURE if !in_subkey => {
                let Some(key) = current.as_mut() else {
                    continue;
                };
                let Some(sig) = self_signature(packet.body, &key.fingerprint) else {
                    continue;
                };
                if key.newest.as_ref().is_none_or(|n| sig.created >= n.created) {
                    key.newest = Some(sig);
                }
            }
            _ => {}
        }
    }
    keys.extend(current.map(KeyBuilder::finish));
    keys
}

fn v4_key(body: &[u8]) -> Option<KeyBuilder> {
    if body.len() < 6 || body[0] != 4 {
        return None;
    }
    let len = u16::try_from(body.len()).ok()?;
    let mut hasher = Sha1::new();
    hasher.update(&[0x99]);
    hasher.update(&len.to_be_bytes());
    hasher.update(body);
    Some(KeyBuilder {
        fingerprint: hasher.finish(),
        created: u64::from(be32(&body[1..5])),
        newest: None,
    })
}

/// Parses a signature and returns it when it is a self-signature that can
/// carry a key expiry: a certification of a user id (types 0x10 to 0x13) or
/// a direct-key signature (0x1F) issued by the key itself (or naming no
/// issuer).
fn self_signature(body: &[u8], fingerprint: &[u8; 20]) -> Option<SelfSignature> {
    let key_id = &fingerprint[12..];
    match body.first()? {
        3 => {
            // Version 3: fixed fields, no expiry.
            let sig_type = *body.get(2)?;
            let created = u64::from(be32(body.get(3..7)?));
            let issuer = body.get(7..15)?;
            (is_self_sig_type(sig_type) && issuer == key_id).then_some(SelfSignature {
                created,
                key_expiry: None,
            })
        }
        4 => {
            let sig_type = *body.get(1)?;
            if !is_self_sig_type(sig_type) {
                return None;
            }
            let hashed_len = usize::from(be16(body.get(4..6)?));
            let hashed = body.get(6..6 + hashed_len)?;
            let unhashed_start = 6 + hashed_len;
            let unhashed_len = usize::from(be16(body.get(unhashed_start..unhashed_start + 2)?));
            let unhashed = body.get(unhashed_start + 2..unhashed_start + 2 + unhashed_len)?;
            let mut created = None;
            let mut key_expiry = None;
            let mut issuer_matches = None;
            for (hashed_area, area) in [(true, hashed), (false, unhashed)] {
                for (kind, data) in subpackets(area) {
                    match kind {
                        2 if hashed_area && data.len() >= 4 => {
                            created = Some(u64::from(be32(data)));
                        }
                        9 if hashed_area && data.len() >= 4 => {
                            key_expiry = Some(u64::from(be32(data)));
                        }
                        16 if data.len() >= 8 => {
                            issuer_matches =
                                Some(issuer_matches.unwrap_or(true) && &data[..8] == key_id);
                        }
                        33 if data.len() >= 21 && data[0] == 4 => {
                            issuer_matches =
                                Some(issuer_matches.unwrap_or(true) && &data[1..21] == fingerprint);
                        }
                        _ => {}
                    }
                }
            }
            if issuer_matches == Some(false) {
                return None;
            }
            Some(SelfSignature {
                created: created?,
                key_expiry,
            })
        }
        _ => None,
    }
}

fn is_self_sig_type(sig_type: u8) -> bool {
    matches!(sig_type, 0x10..=0x13 | 0x1f)
}

/// Splits a signature subpacket area into `(type, data)` pairs.
fn subpackets(mut area: &[u8]) -> Vec<(u8, &[u8])> {
    let mut out = Vec::new();
    while let Some(&l0) = area.first() {
        let (header, len): (usize, usize) = match l0 {
            0..=191 => (1, usize::from(l0)),
            192..=254 => match area.get(1) {
                Some(&l1) => (2, ((usize::from(l0) - 192) << 8) + usize::from(l1) + 192),
                None => break,
            },
            255 => match area.get(1..5) {
                Some(b) => (5, be32(b) as usize),
                None => break,
            },
        };
        let Some((sub, rest)) = header
            .checked_add(len)
            .and_then(|end| Some((area.get(header..end)?, area.get(end..)?)))
        else {
            break;
        };
        if let Some((&kind, data)) = sub.split_first() {
            out.push((kind & 0x7f, data));
        }
        area = rest;
    }
    out
}

/// SHA-1 (FIPS 180-4), used only for OpenPGP version 4 fingerprints.
struct Sha1 {
    state: [u32; 5],
    buffer: Vec<u8>,
    length: u64,
}

impl Sha1 {
    fn new() -> Self {
        Sha1 {
            state: [
                0x6745_2301,
                0xEFCD_AB89,
                0x98BA_DCFE,
                0x1032_5476,
                0xC3D2_E1F0,
            ],
            buffer: Vec::with_capacity(64),
            length: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.length += data.len() as u64;
        if !self.buffer.is_empty() {
            // Complete the block started by an earlier call first.
            let take = (64 - self.buffer.len()).min(data.len());
            self.buffer.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buffer.len() < 64 {
                return;
            }
            let block = std::mem::take(&mut self.buffer);
            self.compress(&block);
            self.buffer = block;
            self.buffer.clear();
        }
        let mut blocks = data.chunks_exact(64);
        for block in &mut blocks {
            self.compress(block);
        }
        self.buffer.extend_from_slice(blocks.remainder());
    }

    fn finish(mut self) -> [u8; 20] {
        let bit_len = self.length.wrapping_mul(8);
        let mut tail = std::mem::take(&mut self.buffer);
        tail.push(0x80);
        while tail.len() % 64 != 56 {
            tail.push(0);
        }
        tail.extend_from_slice(&bit_len.to_be_bytes());
        for block in tail.chunks_exact(64) {
            self.compress(block);
        }
        let mut out = [0u8; 20];
        for (chunk, word) in out.chunks_exact_mut(4).zip(self.state) {
            chunk.copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8]) {
        let mut w = [0u32; 80];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = self.state;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        for (s, v) in self.state.iter_mut().zip([a, b, c, d, e]) {
            *s = s.wrapping_add(v);
        }
    }
}

/// Builders for synthetic keyrings, for the tests of this crate and (with
/// the `testing` feature) of the crates that depend on it.
#[cfg(any(test, feature = "testing"))]
pub mod testing {
    /// A synthetic public key: packets for a version 4 key, one user id and
    /// self-signatures. The key material is arbitrary, so the fingerprint is
    /// whatever its hash gives; read it back with [`super::read_keyring`].
    #[derive(Debug, Clone)]
    pub struct KeySpec {
        /// Seed for the key material, so that different seeds give
        /// different fingerprints.
        pub seed: u8,
        /// Creation time.
        pub created: u32,
        /// `(signature creation time, key expiration seconds)` of each
        /// self-signature, in packet order.
        pub self_sigs: Vec<(u32, Option<u32>)>,
    }

    /// A new-format packet with a one-octet length: every packet these
    /// keys hold is shorter than 192 bytes.
    fn new_packet(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![0xC0 | tag, u8::try_from(body.len()).unwrap()];
        out.extend_from_slice(body);
        out
    }

    fn subpacket(kind: u8, data: &[u8]) -> Vec<u8> {
        let mut out = vec![(data.len() + 1) as u8, kind];
        out.extend_from_slice(data);
        out
    }

    impl KeySpec {
        /// The binary packets.
        pub fn packets(&self) -> Vec<u8> {
            let mut key = vec![4];
            key.extend_from_slice(&self.created.to_be_bytes());
            // RSA with a fake 64-bit modulus and exponent.
            key.push(1);
            key.extend_from_slice(&[0, 64]);
            key.extend_from_slice(&[self.seed | 0x80, 1, 2, 3, 4, 5, 6, 7]);
            key.extend_from_slice(&[0, 17, 1, 0, 1]);
            let fingerprint = super::v4_key(&key).unwrap().fingerprint;
            let mut out = new_packet(super::TAG_PUBLIC_KEY, &key);
            out.extend(new_packet(super::TAG_USER_ID, b"Test Key"));
            for &(created, expiry) in &self.self_sigs {
                let mut hashed = subpacket(2, &created.to_be_bytes());
                if let Some(secs) = expiry {
                    hashed.extend(subpacket(9, &secs.to_be_bytes()));
                }
                hashed.extend(subpacket(33, &[&[4u8][..], &fingerprint].concat()));
                let unhashed = subpacket(16, &fingerprint[12..]);
                let mut sig = vec![4, 0x13, 1, 8];
                sig.extend_from_slice(&(hashed.len() as u16).to_be_bytes());
                sig.extend(hashed);
                sig.extend_from_slice(&(unhashed.len() as u16).to_be_bytes());
                sig.extend(unhashed);
                sig.extend_from_slice(&[0xAB, 0xCD, 0, 8, 0xFF]);
                out.extend(new_packet(super::TAG_SIGNATURE, &sig));
            }
            out
        }

        /// The packets as an ASCII-armoured block.
        pub fn armored(&self) -> String {
            armor(&self.packets())
        }
    }

    /// Wraps packets in ASCII armour (without a CRC line).
    pub fn armor(data: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut b64 = String::new();
        for chunk in data.chunks(3) {
            let n = chunk
                .iter()
                .enumerate()
                .fold(0u32, |acc, (i, &b)| acc | (u32::from(b) << (16 - 8 * i)));
            for i in 0..4 {
                if i <= chunk.len() {
                    b64.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    b64.push('=');
                }
            }
        }
        let mut out = String::from("-----BEGIN PGP PUBLIC KEY BLOCK-----\nComment: test\n\n");
        for line in b64.as_bytes().chunks(64) {
            out.push_str(std::str::from_utf8(line).unwrap());
            out.push('\n');
        }
        out.push_str("-----END PGP PUBLIC KEY BLOCK-----\n");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::testing::KeySpec;
    use super::*;

    fn sha1_hex(data: &[u8]) -> String {
        let mut h = Sha1::new();
        h.update(data);
        h.finish().iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha1_matches_known_vectors() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            sha1_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        assert_eq!(
            sha1_hex(&vec![b'a'; 1_000_000]),
            "34aa973cd4c4daa4f61eeb2bdbad27316534016f"
        );
    }

    #[test]
    fn sha1_gives_the_same_digest_however_the_input_is_split() {
        let data: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        let whole = sha1_hex(&data);
        for sizes in [[1, 63, 64, 872], [0, 65, 127, 808], [3, 5, 200, 792]] {
            let mut h = Sha1::new();
            let mut rest = &data[..];
            for size in sizes {
                let (part, tail) = rest.split_at(size);
                h.update(part);
                rest = tail;
            }
            let split: String = h.finish().iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(split, whole, "{sizes:?}");
        }
    }

    #[test]
    fn base64_decodes_with_and_without_padding() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVs\nbG8").unwrap(), b"hello");
        assert!(base64_decode("a*b").is_none());
    }

    #[test]
    fn binary_and_armored_keyrings_give_the_same_key() {
        let spec = KeySpec {
            seed: 1,
            created: 1_600_000_000,
            self_sigs: vec![(1_600_000_000, None)],
        };
        let binary = read_keyring(&spec.packets());
        let armored = read_keyring(spec.armored().as_bytes());
        assert_eq!(binary.len(), 1);
        assert_eq!(binary, armored);
        assert_eq!(binary[0].fingerprint.len(), 40);
        assert_eq!(binary[0].expires, None);
    }

    #[test]
    fn encoding_by_name_rejects_the_other_encoding() {
        let spec = KeySpec {
            seed: 1,
            created: 1_600_000_000,
            self_sigs: vec![(1_600_000_000, None)],
        };
        let binary = spec.packets();
        let armored = spec.armored();
        let armored = armored.as_bytes();
        for name in ["k.gpg", "k.asc", "k.key", "k"] {
            assert_eq!(
                read_keyring_file(name, &binary, Encoding::ByContents).len(),
                1
            );
            assert_eq!(
                read_keyring_file(name, armored, Encoding::ByContents).len(),
                1
            );
        }
        assert_eq!(
            read_keyring_file("k.asc", armored, Encoding::ByName).len(),
            1
        );
        assert!(read_keyring_file("k.asc", &binary, Encoding::ByName).is_empty());
        for name in ["k.gpg", "k.key", "k.pgp", "k", "k.ASC"] {
            assert_eq!(read_keyring_file(name, &binary, Encoding::ByName).len(), 1);
            assert!(read_keyring_file(name, armored, Encoding::ByName).is_empty());
        }
    }

    #[test]
    fn encoding_by_known_extension_reads_other_names_by_contents() {
        let spec = KeySpec {
            seed: 1,
            created: 1_600_000_000,
            self_sigs: vec![(1_600_000_000, None)],
        };
        let binary = spec.packets();
        let armored = spec.armored();
        let armored = armored.as_bytes();
        let read = |name, bytes| read_keyring_file(name, bytes, Encoding::ByKnownExtension).len();
        assert_eq!(read("k.asc", armored), 1);
        assert_eq!(read("k.asc", &binary), 0);
        assert_eq!(read("k.gpg", &binary), 1);
        assert_eq!(read("k.gpg", armored), 0);
        for name in ["k.key", "k.pgp", "k", "k.ASC", "k.GPG"] {
            assert_eq!(read(name, &binary), 1, "{name}");
            assert_eq!(read(name, armored), 1, "{name}");
        }
    }

    #[test]
    fn the_newest_self_signature_sets_the_expiry() {
        let spec = KeySpec {
            seed: 2,
            created: 1_000,
            self_sigs: vec![(3_000, None), (2_000, Some(500))],
        };
        let key = &read_keyring(&spec.packets())[0];
        assert_eq!(key.expires, None);
        let spec = KeySpec {
            seed: 2,
            created: 1_000,
            self_sigs: vec![(2_000, None), (3_000, Some(500))],
        };
        let key = &read_keyring(&spec.packets())[0];
        assert_eq!(key.expires, Some(1_500));
        assert!(key.is_expired(1_500));
        assert!(!key.is_expired(1_499));
    }

    #[test]
    fn several_keys_and_garbage() {
        let a = KeySpec {
            seed: 3,
            created: 10,
            self_sigs: vec![(10, None)],
        };
        let b = KeySpec {
            seed: 4,
            created: 10,
            self_sigs: vec![(10, Some(5))],
        };
        let mut both = a.packets();
        both.extend(b.packets());
        let keys = read_keyring(&both);
        assert_eq!(keys.len(), 2);
        assert_ne!(keys[0].fingerprint, keys[1].fingerprint);
        let text = format!("junk\n{}\nmore\n{}", a.armored(), b.armored());
        assert_eq!(read_keyring(text.as_bytes()), keys);
        assert!(read_keyring(b"not a key").is_empty());
        assert!(read_keyring(b"").is_empty());
        assert!(read_keyring(&[0x99, 0xff]).is_empty());
    }

    #[test]
    fn armor_with_crc_and_no_headers() {
        let spec = KeySpec {
            seed: 5,
            created: 10,
            self_sigs: vec![(10, None)],
        };
        let armored = spec.armored().replace("Comment: test\n\n", "\n");
        let with_crc = armored.replace("-----END", "=abcd\n-----END");
        assert_eq!(read_keyring(with_crc.as_bytes()).len(), 1);
        let headerless = spec.armored().replace("Comment: test\n\n", "");
        assert_eq!(read_keyring(headerless.as_bytes()).len(), 1);
    }

    #[test]
    fn packet_lengths_in_every_form() {
        // New format: one, two and five octets; a partial length is not
        // read.
        assert_eq!(packet_header(&[0xC6, 5]), Some((6, 2, 5)));
        assert_eq!(packet_header(&[0xC6, 192, 0]), Some((6, 3, 192)));
        assert_eq!(packet_header(&[0xC6, 223, 255]), Some((6, 3, 8383)));
        assert_eq!(packet_header(&[0xC6, 255, 0, 0, 1, 0]), Some((6, 6, 256)));
        assert_eq!(packet_header(&[0xC6, 224]), None);
        assert_eq!(packet_header(&[0xC6, 192]), None);
        // Old format: one, two and four octets, and the rest of the data.
        assert_eq!(packet_header(&[0x98, 5]), Some((6, 2, 5)));
        assert_eq!(packet_header(&[0x99, 1, 0]), Some((6, 3, 256)));
        assert_eq!(packet_header(&[0x9A, 0, 0, 1, 0]), Some((6, 5, 256)));
        assert_eq!(packet_header(&[0x9B, 1, 2, 3]), Some((6, 1, 3)));
        assert_eq!(packet_header(&[0x18]), None);
        // A packet longer than the data ends the list.
        let list = packets(&[0xCD, 2, b'a', b'b', 0xCD, 9, b'c']);
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].tag, list[0].body), (13, &b"ab"[..]));
    }

    #[test]
    fn subpacket_lengths_in_every_form() {
        // One octet, two octets, an empty subpacket, five octets.
        let mut area = vec![2, 9, 0xAA, 192, 0, 7];
        area.extend([7; 191]);
        area.extend([0, 255, 0, 0, 0, 2, 16, 0xBB]);
        assert_eq!(
            subpackets(&area),
            vec![(9, &[0xAA][..]), (7, &[7; 191][..]), (16, &[0xBB][..])]
        );
        // A length or a body cut short ends the list.
        assert!(subpackets(&[192]).is_empty());
        assert!(subpackets(&[255, 0, 0]).is_empty());
        assert!(subpackets(&[5, 1]).is_empty());
    }

    /// A version 4 signature body of `sig_type` with these subpacket areas.
    fn v4_signature(sig_type: u8, hashed: &[u8], unhashed: &[u8]) -> Vec<u8> {
        let mut body = vec![4, sig_type, 1, 8];
        body.extend_from_slice(&(hashed.len() as u16).to_be_bytes());
        body.extend_from_slice(hashed);
        body.extend_from_slice(&(unhashed.len() as u16).to_be_bytes());
        body.extend_from_slice(unhashed);
        body
    }

    #[test]
    fn which_signatures_are_self_signatures() {
        let fingerprint = [7u8; 20];
        let key_id = [7u8; 8];
        // Version 3: type, creation and issuer at fixed places, no expiry.
        let mut v3 = vec![3, 5, 0x13, 0, 0, 0, 42];
        v3.extend(key_id);
        let read =
            |body: &[u8]| self_signature(body, &fingerprint).map(|s| (s.created, s.key_expiry));
        assert_eq!(read(&v3), Some((42, None)));
        let mut other = v3.clone();
        other[7] = 8;
        assert_eq!(read(&other), None);
        assert_eq!(read(&v3[..10]), None);
        // Version 4: a binding of a subkey is no self-signature; unknown
        // subpackets are passed over; another issuer is no self-signature.
        let created = [5, 2, 0, 0, 0, 42];
        assert_eq!(read(&v4_signature(0x18, &created, &[])), None);
        let flags = [2, 27, 3];
        let hashed = [&created[..], &flags[..]].concat();
        assert_eq!(read(&v4_signature(0x13, &hashed, &[])), Some((42, None)));
        let issuer = [&[9u8, 16][..], &[8u8; 8][..]].concat();
        assert_eq!(read(&v4_signature(0x13, &hashed, &issuer)), None);
        // Any other version is not read.
        assert_eq!(read(&[5, 0x13]), None);
    }

    /// A new-format packet.
    fn packet(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![0xC0 | tag, body.len() as u8];
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn only_the_primary_keys_own_signatures_count() {
        let spec = KeySpec {
            seed: 6,
            created: 10,
            self_sigs: vec![(10, Some(5))],
        };
        let expired_later = v4_signature(0x13, &[5, 2, 0, 0, 0, 20, 5, 9, 0, 0, 0, 90], &[]);
        // A signature before any key, one by no self-signature type, a
        // subkey with a signature of its own, a trust packet, and a key that
        // is not version 4 with its signature: none of them changes the
        // key, and the old key is not reported.
        let mut data = packet(TAG_SIGNATURE, &expired_later);
        data.extend(spec.packets());
        data.extend(packet(
            TAG_SIGNATURE,
            &v4_signature(0x00, &[5, 2, 0, 0, 0, 30], &[]),
        ));
        data.extend(packet(TAG_PUBLIC_SUBKEY, &[4, 0, 0, 0, 10, 1]));
        data.extend(packet(TAG_SIGNATURE, &expired_later));
        data.extend(packet(12, b"trust"));
        let keys = read_packets(&data);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].expires, Some(15));
        let mut old = packet(TAG_PUBLIC_KEY, &[3, 0, 0, 0, 10, 1]);
        old.extend(packet(TAG_SIGNATURE, &expired_later));
        assert!(read_packets(&old).is_empty());
        assert!(read_packets(&packet(TAG_PUBLIC_KEY, &[4, 0, 0])).is_empty());
    }

    #[test]
    fn armour_lines_after_the_checksum_and_broken_base64() {
        let spec = KeySpec {
            seed: 7,
            created: 10,
            self_sigs: vec![(10, None)],
        };
        let after_crc = spec
            .armored()
            .replace("-----END", "=abcd\nstray line\n-----END");
        assert_eq!(read_keyring(after_crc.as_bytes()).len(), 1);
        let broken = spec
            .armored()
            .replace("Comment: test\n\n", "Comment: test\n\n*\n");
        assert!(read_armored(&broken).is_empty());
        // Padding where the data does not fill the last group of three.
        assert!(super::testing::armor(&[1, 2, 3, 4]).contains("\nAQIDBA==\n"));
    }
}
