//! The support bundle's container: a POSIX ustar archive of regular files,
//! compressed as one gzip member (RFC 1952) with the doctor's own
//! [`deflate`](crate::deflate) coder.
//!
//! Every header field that could carry the time, the user or the machine
//! is fixed: members have mode 0644, owner and group 0 with no names, and
//! modification time 0; the gzip header has no name, no time and no extra
//! fields. The bytes therefore depend only on the members' names and
//! contents.

/// Size of a tar block.
const BLOCK: usize = 512;
/// The archive is padded to a multiple of this many bytes (20 blocks,
/// tar's default blocking).
const RECORD: usize = 20 * BLOCK;
/// Longest member name the archive stores (no ustar name prefix is used).
pub const MAX_NAME: usize = 100;

/// Why an archive cannot be made.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// A member name is empty, longer than [`MAX_NAME`] bytes or not
    /// plain ASCII.
    #[error("cannot store the member name {0:?}")]
    BadName(String),
}

/// A ustar archive holding `members` (name and contents), in that order,
/// all regular files.
pub fn ustar(members: &[(&str, &[u8])]) -> Result<Vec<u8>, ArchiveError> {
    let mut out = Vec::new();
    for (name, contents) in members {
        out.extend_from_slice(&header(name, contents.len())?);
        out.extend_from_slice(contents);
        out.resize(out.len().next_multiple_of(BLOCK), 0);
    }
    out.resize(out.len() + 2 * BLOCK, 0);
    out.resize(out.len().next_multiple_of(RECORD), 0);
    Ok(out)
}

/// Writes `value` as `width - 1` octal digits and a NUL.
fn octal(field: &mut [u8], value: u64) {
    let width = field.len() - 1;
    let text = format!("{value:0width$o}");
    field[..width].copy_from_slice(&text.as_bytes()[text.len() - width..]);
    field[width] = 0;
}

fn header(name: &str, size: usize) -> Result<[u8; BLOCK], ArchiveError> {
    if name.is_empty()
        || name.len() > MAX_NAME
        || !name.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
    {
        return Err(ArchiveError::BadName(name.to_owned()));
    }
    let mut h = [0u8; BLOCK];
    h[..name.len()].copy_from_slice(name.as_bytes());
    octal(&mut h[100..108], 0o644); // mode
    octal(&mut h[108..116], 0); // uid
    octal(&mut h[116..124], 0); // gid
    octal(&mut h[124..136], size as u64); // size
    octal(&mut h[136..148], 0); // mtime
    h[148..156].fill(b' '); // the checksum counts as spaces
    h[156] = b'0'; // regular file
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    // User and group names stay empty, and so do the device numbers (zero),
    // which GNU tar leaves blank for anything but a device.
    let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
    // Six octal digits, a NUL and a space, as GNU tar writes it.
    h[148..154].copy_from_slice(format!("{sum:06o}").as_bytes());
    h[154] = 0;
    h[155] = b' ';
    Ok(h)
}

/// `data` as one gzip member: the ten-byte header with no flags, no time,
/// no extra flags and the Unix OS byte, the DEFLATE stream, then the
/// CRC-32 and the length modulo 2^32, little-endian.
pub fn gzip(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3];
    out.extend_from_slice(&crate::deflate::compress(data));
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

/// The CRC-32 gzip and zlib use (reflected polynomial `0xEDB88320`).
pub fn crc32(data: &[u8]) -> u32 {
    let table: [u32; 256] = std::array::from_fn(|n| {
        (0..8).fold(n as u32, |c, _| {
            if c & 1 == 1 {
                0xedb8_8320 ^ (c >> 1)
            } else {
                c >> 1
            }
        })
    });
    !data.iter().fold(!0u32, |c, &b| {
        table[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_check_value() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn ustar_layout() {
        let tar = ustar(&[("dir/a.txt", b"hello\n"), ("dir/b.json", b"")]).unwrap();
        assert_eq!(tar.len(), 10240);
        let h = &tar[..512];
        assert_eq!(&h[..9], b"dir/a.txt");
        assert_eq!(&h[100..108], b"0000644\0");
        assert_eq!(&h[108..124], b"0000000\x000000000\0");
        assert_eq!(&h[124..136], b"00000000006\0");
        assert_eq!(&h[136..148], b"00000000000\0");
        assert_eq!(h[156], b'0');
        assert_eq!(&h[257..265], b"ustar\x0000");
        assert!(h[265..345].iter().all(|&b| b == 0));
        let unsigned: u32 = h
            .iter()
            .enumerate()
            .map(|(i, &b)| u32::from(if (148..156).contains(&i) { b' ' } else { b }))
            .sum();
        let recorded = std::str::from_utf8(&h[148..154]).unwrap();
        assert_eq!(u32::from_str_radix(recorded, 8).unwrap(), unsigned);
        assert_eq!(&h[154..156], b"\0 ");
        assert_eq!(&tar[512..518], b"hello\n");
        assert_eq!(&tar[1024..1034], b"dir/b.json");
        // Two zero blocks follow the last member, then the record padding.
        assert!(tar[1536..].iter().all(|&b| b == 0));
        assert!(ustar(&[(&"x".repeat(101), b"")]).is_err());
        assert!(ustar(&[("", b"")]).is_err());
    }

    #[test]
    fn gzip_member() {
        let data = b"regolith-report\n".repeat(100);
        let gz = gzip(&data);
        assert_eq!(&gz[..10], &[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3]);
        let n = gz.len();
        assert_eq!(gz[n - 8..n - 4], crc32(&data).to_le_bytes());
        assert_eq!(gz[n - 4..], (data.len() as u32).to_le_bytes());
        assert_eq!(crate::deflate::tests::inflate(&gz[10..n - 8]), data);
    }
}
