//! The serialised (binary) form of GVariant values, as dconf databases
//! store them.
//!
//! Data that is not in normal form is read the way GLib reads untrusted
//! data: a part that cannot be made sense of reads as the default value of
//! its type (zero, the empty string, an empty container), and a variant
//! whose type string is invalid reads as the unit tuple `()`.

use super::ty::{MAX_DEPTH, Type, align};
use super::value::Value;

/// Reads `data` as a value of type `ty`. `swapped` is set for data written
/// with the other byte order (numbers are swapped; framing offsets are
/// always little-endian).
pub fn from_bytes(ty: &Type, data: &[u8], swapped: bool) -> Value {
    read(ty, data, swapped, 0)
}

/// The default value of a type: what a part reads as when it cannot be
/// read.
pub fn default_of(ty: &Type) -> Value {
    match ty.class() {
        b'b' => Value::Bool(false),
        b'y' => Value::Byte(0),
        b'n' => Value::Int16(0),
        b'q' => Value::Uint16(0),
        b'i' => Value::Int32(0),
        b'u' => Value::Uint32(0),
        b'x' => Value::Int64(0),
        b't' => Value::Uint64(0),
        b'h' => Value::Handle(0),
        b'd' => Value::Double(0.0),
        b's' => Value::String(String::new()),
        b'o' => Value::ObjectPath("/".into()),
        b'g' => Value::Signature(String::new()),
        b'v' => Value::Variant(Box::new(Value::Tuple(Vec::new()))),
        b'm' => Value::Maybe(ty.clone(), None),
        b'a' => Value::Array(ty.clone(), Vec::new()),
        b'{' => {
            let items = ty.items();
            Value::DictEntry(
                Box::new(default_of(&items[0])),
                Box::new(default_of(&items[1])),
            )
        }
        _ => Value::Tuple(ty.items().iter().map(default_of).collect()),
    }
}

fn offset_size(container: usize) -> usize {
    match container {
        0 => 0,
        1..=0xff => 1,
        0x100..=0xffff => 2,
        0x1_0000..=0xffff_ffff => 4,
        _ => 8,
    }
}

fn read_offset(data: &[u8], pos: usize, size: usize) -> usize {
    let mut value: u64 = 0;
    for (i, b) in data[pos..pos + size].iter().enumerate() {
        value |= u64::from(*b) << (8 * i);
    }
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn number<const N: usize>(data: &[u8], swapped: bool) -> Option<[u8; N]> {
    let mut bytes: [u8; N] = data.try_into().ok()?;
    if swapped {
        bytes.reverse();
    }
    Some(bytes)
}

fn string(data: &[u8]) -> Option<String> {
    let (last, body) = data.split_last()?;
    if *last != 0 || body.contains(&0) {
        return None;
    }
    String::from_utf8(body.to_vec()).ok()
}

fn read(ty: &Type, data: &[u8], swapped: bool, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return default_of(ty);
    }
    let value = match ty.class() {
        b'b' => data
            .first()
            .filter(|_| data.len() == 1)
            .map(|b| Value::Bool(*b != 0)),
        b'y' => number::<1>(data, swapped).map(|b| Value::Byte(b[0])),
        b'n' => number(data, swapped).map(|b| Value::Int16(i16::from_le_bytes(b))),
        b'q' => number(data, swapped).map(|b| Value::Uint16(u16::from_le_bytes(b))),
        b'i' => number(data, swapped).map(|b| Value::Int32(i32::from_le_bytes(b))),
        b'h' => number(data, swapped).map(|b| Value::Handle(i32::from_le_bytes(b))),
        b'u' => number(data, swapped).map(|b| Value::Uint32(u32::from_le_bytes(b))),
        b'x' => number(data, swapped).map(|b| Value::Int64(i64::from_le_bytes(b))),
        b't' => number(data, swapped).map(|b| Value::Uint64(u64::from_le_bytes(b))),
        b'd' => number(data, swapped).map(|b| Value::Double(f64::from_le_bytes(b))),
        b's' => string(data).map(Value::String),
        b'o' => string(data)
            .filter(|s| super::text::is_object_path(s))
            .map(Value::ObjectPath),
        b'g' => string(data)
            .filter(|s| super::text::is_signature(s))
            .map(Value::Signature),
        b'v' => Some(Value::Variant(Box::new(variant(data, swapped, depth)))),
        b'm' => Some(maybe(ty, data, swapped, depth)),
        b'a' => Some(array(ty, data, swapped, depth)),
        _ => tuple(ty, data, swapped, depth),
    };
    value.unwrap_or_else(|| default_of(ty))
}

/// The value inside a serialised `v`: the unit tuple `()` when its type
/// string is not one.
fn variant(data: &[u8], swapped: bool, depth: usize) -> Value {
    let unit = || Value::Tuple(Vec::new());
    let Some(nul) = data.iter().rposition(|&b| b == 0) else {
        return unit();
    };
    let Ok(type_string) = std::str::from_utf8(&data[nul + 1..]) else {
        return unit();
    };
    match Type::parse(type_string).filter(Type::is_definite) {
        Some(ty) => read(&ty, &data[..nul], swapped, depth + 1),
        None => unit(),
    }
}

fn maybe(ty: &Type, data: &[u8], swapped: bool, depth: usize) -> Value {
    let element = ty.element();
    let child = match element.fixed_size() {
        Some(size) if data.len() == size => Some(data),
        Some(_) => None,
        None if data.is_empty() => None,
        None => Some(&data[..data.len() - 1]),
    };
    Value::Maybe(
        ty.clone(),
        child.map(|bytes| Box::new(read(&element, bytes, swapped, depth + 1))),
    )
}

fn array(ty: &Type, data: &[u8], swapped: bool, depth: usize) -> Value {
    let element = ty.element();
    let mut items = Vec::new();
    if let Some(size) = element.fixed_size() {
        if data.len() % size == 0 {
            items = data
                .chunks(size)
                .map(|chunk| read(&element, chunk, swapped, depth + 1))
                .collect();
        }
        return Value::Array(ty.clone(), items);
    }
    let osz = offset_size(data.len());
    if osz == 0 {
        return Value::Array(ty.clone(), items);
    }
    let last_end = read_offset(data, data.len() - osz, osz);
    if last_end > data.len() || (data.len() - last_end) % osz != 0 {
        return Value::Array(ty.clone(), items);
    }
    let n = (data.len() - last_end) / osz;
    let alignment = element.alignment();
    let mut prev_end = 0;
    for i in 0..n {
        let start = align(prev_end, alignment);
        let end = read_offset(data, last_end + i * osz, osz);
        let bytes = if start <= end && end <= last_end {
            &data[start..end]
        } else {
            &[][..]
        };
        items.push(read(&element, bytes, swapped, depth + 1));
        prev_end = end;
    }
    Value::Array(ty.clone(), items)
}

fn tuple(ty: &Type, data: &[u8], swapped: bool, depth: usize) -> Option<Value> {
    if let Some(size) = ty.fixed_size() {
        if data.len() != size {
            return None;
        }
    }
    let members = ty.items();
    let osz = offset_size(data.len());
    let variable = members
        .iter()
        .take(members.len().saturating_sub(1))
        .filter(|m| m.fixed_size().is_none())
        .count();
    let offsets_bytes = variable * osz;
    if offsets_bytes > data.len() {
        return None;
    }
    let body_end = data.len() - offsets_bytes;
    let mut pos = 0;
    let mut used = 0;
    let mut values = Vec::with_capacity(members.len());
    for (index, member) in members.iter().enumerate() {
        let start = align(pos, member.alignment());
        let end = match member.fixed_size() {
            Some(size) => start + size,
            None if index + 1 == members.len() => body_end,
            None => {
                used += 1;
                read_offset(data, data.len() - used * osz, osz)
            }
        };
        let bytes = if start <= end && end <= body_end {
            &data[start..end]
        } else {
            &[][..]
        };
        values.push(read(member, bytes, swapped, depth + 1));
        pos = end.max(start);
    }
    Some(if ty.is_dict_entry() {
        let mut values = values.into_iter();
        let key = values.next().expect("a key");
        let value = values.next().expect("a value");
        Value::DictEntry(Box::new(key), Box::new(value))
    } else {
        Value::Tuple(values)
    })
}

/// Reads a serialised `v` (the form dconf stores every value in) and
/// returns the value inside it.
pub fn from_variant_bytes(data: &[u8], swapped: bool) -> Value {
    variant(data, swapped, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_normal_form() {
        // 's' "hi" in a variant: "hi\0" then "\0s".
        assert_eq!(
            from_variant_bytes(b"hi\0\0s", false),
            Value::String("hi".into())
        );
        // 'u' 300, aligned at 0.
        let mut data = 300u32.to_le_bytes().to_vec();
        data.extend_from_slice(b"\0u");
        assert_eq!(from_variant_bytes(&data, false), Value::Uint32(300));
        // as ['a', 'bc']: "a\0bc\0" then offsets 2, 5.
        let v = from_bytes(&Type::of("as"), b"a\0bc\0\x02\x05", false);
        assert_eq!(v.print(), "['a', 'bc']");
        // (si) ('x', 7): "x\0", pad to 4, 7, no offset for the last.
        let v = from_bytes(&Type::of("(si)"), b"x\0\0\0\x07\0\0\0\x02", false);
        assert_eq!(v.print(), "('x', 7)");
        // (is) (7, 'x'): 7 then "x\0"; the last member needs no offset.
        let v = from_bytes(&Type::of("(is)"), b"\x07\0\0\0x\0", false);
        assert_eq!(v.print(), "(7, 'x')");
        // swapped byte order
        let v = from_bytes(&Type::of("u"), &300u32.to_be_bytes(), true);
        assert_eq!(v, Value::Uint32(300));
    }

    #[test]
    fn broken_data_reads_as_defaults() {
        assert_eq!(from_bytes(&Type::of("u"), b"\x01", false), Value::Uint32(0));
        assert_eq!(
            from_bytes(&Type::of("s"), b"abc", false),
            Value::String(String::new())
        );
        assert_eq!(
            from_variant_bytes(b"abc\0zz", false),
            Value::Tuple(Vec::new())
        );
        assert_eq!(
            from_bytes(&Type::of("as"), b"\x09", false).print(),
            "@as []"
        );
    }

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn data_reads_as_glib_reads_untrusted_data() {
        // Each expected answer is GLib 2.88's: `g_variant_new_from_bytes`
        // with the data not trusted, then `g_variant_print`; `DS` reads
        // data of the other byte order (`g_variant_byteswap`).
        for (op, ty, data, glib) in [
            ("D", "b", "010203", "false"),
            ("D", "y", "010203", "byte 0x00"),
            ("D", "n", "010203", "int16 0"),
            ("D", "q", "010203", "uint16 0"),
            ("D", "i", "010203", "0"),
            ("D", "u", "010203", "uint32 0"),
            ("D", "x", "010203", "int64 0"),
            ("D", "t", "010203", "uint64 0"),
            ("D", "h", "010203", "handle 0"),
            ("D", "d", "010203", "0.0"),
            ("D", "b", "02", "true"),
            ("D", "s", "616263", "''"),
            ("D", "o", "612f6200", "objectpath '/'"),
            ("D", "o", "2f6f6b00", "objectpath '/ok'"),
            ("D", "g", "7a7a00", "signature ''"),
            ("D", "g", "617b73767d00", "signature 'a{sv}'"),
            ("D", "s", "61006200", "''"),
            ("DS", "n", "0003", "int16 3"),
            ("DS", "q", "0003", "uint16 3"),
            ("DS", "i", "00000003", "3"),
            ("DS", "u", "00000003", "uint32 3"),
            ("DS", "x", "0000000000000003", "int64 3"),
            ("DS", "t", "0000000000000003", "uint64 3"),
            ("DS", "h", "00000003", "handle 3"),
            ("DS", "d", "3ff8000000000000", "1.5"),
            ("DS", "y", "05", "byte 0x05"),
            ("D", "v", "616263", "<()>"),
            ("D", "v", "0700fffe", "<()>"),
            ("D", "v", "00612a", "<()>"),
            ("D", "v", "010000000075", "<uint32 1>"),
            ("D", "v", "00002829", "<()>"),
            ("D", "v", "2a00000000000000006d74", "<@mt 42>"),
            ("D", "mi", "", "@mi nothing"),
            ("D", "mi", "05000000", "@mi 5"),
            ("D", "mi", "0500", "@mi nothing"),
            ("D", "ms", "", "@ms nothing"),
            ("D", "ms", "68690000", "@ms 'hi'"),
            ("D", "mmi", "0500000000", "@mmi 5"),
            ("D", "ai", "0100000002000000", "[1, 2]"),
            ("D", "ai", "010000", "@ai []"),
            ("D", "as", "", "@as []"),
            ("D", "as", "610009", "@as []"),
            ("D", "as", "61006263000201", "['', '', '', '', '', '']"),
            ("D", "as", "61006263000207", "@as []"),
            ("D", "(ii)", "01000000", "(0, 0)"),
            ("D", "(si)", "780000000700000009", "('', 0)"),
            ("D", "(ss)", "05", "('', '')"),
            ("D", "(ss)", "", "('', '')"),
            ("D", "{si}", "6b0000000700000002", "{'k', 7}"),
            ("D", "{si}", "01", "{'', 0}"),
            ("D", "a{sv}", "", "@a{sv} {}"),
            ("D", "(sss)", "6100620063000402", "('a', 'b', 'c')"),
            ("D", "()", "00", "()"),
            ("D", "()", "", "()"),
            ("D", "(miasas)", "01", "(@mi nothing, @as [], @as [])"),
        ] {
            let value = from_bytes(&Type::of(ty), &hex(data), op == "DS");
            assert_eq!(value.print(), glib, "{op} {ty} {data}");
        }
    }

    #[test]
    fn defaults_are_glibs_and_offsets_widen_with_the_container() {
        // What GLib reads for data that makes no sense, type by type.
        for (ty, glib) in [
            ("mi", "@mi nothing"),
            ("as", "@as []"),
            ("{si}", "{'', 0}"),
            ("(mia{si}v)", "(@mi nothing, @a{si} {}, <()>)"),
        ] {
            assert_eq!(default_of(&Type::of(ty)).print(), glib, "{ty}");
        }
        for (size, width) in [(0, 0), (0xff, 1), (0x100, 2), (0x1_0000, 4)] {
            assert_eq!(offset_size(size), width, "{size}");
        }
        assert_eq!(offset_size(0xffff_ffff), 4);
        // Past 4 GiB, as GLib, eight bytes.
        assert_eq!(offset_size(usize::MAX), 8);
    }

    /// The normal form of an array of strings with offsets of `size` bytes.
    fn strings_with_offsets(items: &[String], size: usize) -> Vec<u8> {
        let mut body = Vec::new();
        let mut ends = Vec::new();
        for item in items {
            body.extend_from_slice(item.as_bytes());
            body.push(0);
            ends.push(body.len());
        }
        for end in ends {
            body.extend_from_slice(&end.to_le_bytes()[..size]);
        }
        body
    }

    #[test]
    fn arrays_past_255_and_65535_bytes_take_wider_offsets() {
        for (items, size) in [
            ((0..100).map(|i| format!("x{i}")).collect::<Vec<_>>(), 2),
            ((0..100).map(|_| "y".repeat(700)).collect(), 4),
        ] {
            let value = from_bytes(&Type::of("as"), &strings_with_offsets(&items, size), false);
            let read: Vec<&str> = value.as_strs().unwrap();
            assert_eq!(read, items, "{size}-byte offsets");
        }
    }

    #[test]
    fn variants_nested_past_the_limit_read_as_the_unit_tuple() {
        let mut data = 1u32.to_le_bytes().to_vec();
        data.extend_from_slice(b"\0u");
        for _ in 0..130 {
            data.extend_from_slice(b"\0v");
        }
        // The variants nest up to the limit; the next one reads as its
        // default, and the number inside is never reached.
        let text = from_bytes(&Type::of("v"), &data, false).print();
        assert!(text.contains("<()>") && !text.contains("uint32"), "{text}");
    }
}
