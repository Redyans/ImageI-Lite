use super::formats::{self, Raw};
use super::*;

fn u32_at(data: &[u8], offset: usize, big: bool) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(if big {
        u32::from_be_bytes(bytes)
    } else {
        u32::from_le_bytes(bytes)
    })
}
fn u64_at(data: &[u8], offset: usize, big: bool) -> Option<u64> {
    let bytes = data.get(offset..offset + 8)?.try_into().ok()?;
    Some(if big {
        u64::from_be_bytes(bytes)
    } else {
        u64::from_le_bytes(bytes)
    })
}
fn level_count(w: u32, h: u32, levels: u32) -> Option<u32> {
    let count = levels.max(1);
    (count <= 32 && count <= 32 - w.max(h).leading_zeros()).then_some(count)
}
fn end(file: &File, offset: u64, size: u64) -> Option<()> {
    (offset.checked_add(size)? <= file.metadata().ok()?.len()).then_some(())
}
fn metadata(f: &mut File, offset: u64, len: u64, big: bool, s: &mut Surface) -> Option<()> {
    if len == 0 {
        return Some(());
    }
    if len > 1024 * 1024 {
        return None;
    }
    let bytes = bytes_at(f, offset, len)?;
    let mut cursor = 0;
    while cursor < bytes.len() {
        let n = u32_at(&bytes, cursor, big)? as usize;
        cursor += 4;
        let value = bytes.get(cursor..cursor.checked_add(n)?)?;
        if let Some(at) = value.iter().position(|&b| b == 0) {
            let key = &value[..at];
            let data = &value[at + 1..];
            if key == b"KTXorientation" {
                // KTX1 uses S=r,T=d. KTX2 stores rd. Both are accepted.
                s.flip_x = data.starts_with(b"l") || data.windows(3).any(|s| s == b"S=l");
                s.flip_y = data.get(1) == Some(&b'u') || data.windows(3).any(|s| s == b"T=u");
            } else if key == b"KTXswizzle" && data.len() >= 4 {
                let map: [u8; 4] = data[..4].try_into().ok()?;
                if !map
                    .iter()
                    .all(|v| matches!(v, b'r' | b'g' | b'b' | b'a' | b'0' | b'1'))
                {
                    return None;
                }
                s.swizzle = map;
            }
        }
        cursor = cursor.checked_add(n)?.checked_add(3)? & !3;
    }
    (cursor == bytes.len()).then_some(())
}
pub(super) fn astc(f: &mut File) -> Option<Surface> {
    let mut h = [0; 16];
    read_at(f, 0, &mut h)?;
    if h[..4] != [0x13, 0xab, 0xa1, 0x5c] || h[6] != 1 {
        return None;
    }
    let n = |at| u32::from_le_bytes([h[at], h[at + 1], h[at + 2], 0]);
    let (w, height) = (n(7), n(10));
    dimensions(w, height)?;
    if n(13) != 1 {
        return None;
    }
    let format = formats::astc_size(usize::from(h[4]), usize::from(h[5]))?;
    let mut s = Surface::new(w, height, format, 16, 0);
    s.length = s.needed()?;
    s.unpacked = s.length;
    end(f, 16, s.length)?;
    Some(s)
}
pub(super) fn ktx(f: &mut File, edge: u32) -> Option<Surface> {
    let mut h = [0; 64];
    read_at(f, 0, &mut h)?;
    if &h[..12] != b"\xabKTX 11\xbb\r\n\x1a\n" {
        return None;
    }
    let big = match &h[12..16] {
        [1, 2, 3, 4] => false,
        [4, 3, 2, 1] => true,
        _ => return None,
    };
    let n = |at| u32_at(&h, at, big);
    let (w, height) = (n(36)?, n(40)?.max(1));
    dimensions(w, height)?;
    let (faces, layers) = (n(52)?, n(48)?);
    if n(44)? > 1 || layers > 0 || !matches!(faces, 1 | 6) {
        return None;
    }
    let format = formats::gl(n(28)?, n(16)?, n(24)?, big)?;
    let selected = pick_level(w, height, level_count(w, height, n(56)?)?, edge);
    let mut offset = 64u64.checked_add(u64::from(n(60)?))?;
    for level in 0..=selected {
        let mut size = [0; 4];
        read_at(f, offset, &mut size)?;
        let length = u64::from(u32_at(&size, 0, big)?);
        offset = offset.checked_add(4)?;
        if level == selected {
            let mut s = Surface::new(
                (w >> level).max(1),
                (height >> level).max(1),
                format,
                offset,
                length,
            );
            if matches!(format, Format::Raw(_)) {
                s.row_alignment = 4;
            }
            if s.needed()? > length {
                return None;
            }
            end(f, offset, length)?;
            metadata(f, 64, u64::from(n(60)?), big, &mut s)?;
            return Some(s);
        }
        offset = offset
            .checked_add(((length.checked_add(3)? & !3) * u64::from(faces)).checked_add(3)? & !3)?;
        end(f, offset, 0)?;
    }
    None
}
pub(super) fn ktx2(f: &mut File, edge: u32) -> Option<Surface> {
    let mut h = [0; 80];
    read_at(f, 0, &mut h)?;
    if &h[..12] != b"\xabKTX 20\xbb\r\n\x1a\n" {
        return None;
    }
    let n = |at| u32_at(&h, at, false);
    let (w, height) = (n(20)?, n(24)?.max(1));
    dimensions(w, height)?;
    if n(28)? > 1 || !matches!(n(36)?, 1 | 6) || n(32)? > 2048 {
        return None;
    }
    let format = formats::vk(n(12)?)?;
    let levels = level_count(w, height, n(40)?)?;
    let level = pick_level(w, height, levels, edge);
    let mut index = [0; 24];
    read_at(f, 80 + u64::from(level) * 24, &mut index)?;
    let offset = u64_at(&index, 0, false)?;
    let length = u64_at(&index, 8, false)?;
    if offset < 80 + u64::from(levels) * 24 || !matches!(n(44)?, 0 | 2 | 3) {
        return None;
    }
    let mut s = Surface::new(
        (w >> level).max(1),
        (height >> level).max(1),
        format,
        offset,
        length,
    );
    s.compression = n(44)?;
    s.unpacked = u64_at(&index, 16, false)?;
    if s.compression == 0 && s.unpacked != s.length {
        return None;
    }
    if s.needed()? > s.unpacked {
        return None;
    }
    end(f, offset, length)?;
    metadata(f, u64::from(n(56)?), u64::from(n(60)?), false, &mut s)?;
    Some(s)
}
pub(super) fn pvr(f: &mut File, edge: u32) -> Option<Surface> {
    let mut h = [0; 52];
    read_at(f, 0, &mut h)?;
    let big = match &h[..4] {
        b"PVR\x03" => false,
        b"\x03RVP" => true,
        _ => return pvr2(f, &h, edge),
    };
    let n = |at| u32_at(&h, at, big);
    let (w, height) = (n(28)?, n(24)?);
    dimensions(w, height)?;
    if n(32)? > 1 || n(36)? == 0 || n(36)? > 2048 || !matches!(n(40)?, 1 | 6) {
        return None;
    }
    let format = formats::pvr(u64_at(&h, 8, big)?, n(20)?, big)?;
    let count = level_count(w, height, n(44)?)?;
    let selected = pick_level(w, height, count, edge);
    let meta = n(48)?;
    if meta > 1024 * 1024 {
        return None;
    }
    let mut offset = 52u64.checked_add(u64::from(meta))?;
    let mut surface = None;
    for level in 0..=selected {
        let mut s = Surface::new(
            (w >> level).max(1),
            (height >> level).max(1),
            format,
            offset,
            0,
        );
        s.length = s.needed()?;
        s.unpacked = s.length;
        if level == selected {
            surface = Some(s);
            break;
        }
        offset = offset.checked_add(
            s.length
                .checked_mul(u64::from(n(36)?))?
                .checked_mul(u64::from(n(40)?))?,
        )?;
    }
    let mut s = surface?;
    end(f, s.offset, s.length)?;
    if meta != 0 {
        let data = bytes_at(f, 52, u64::from(meta))?;
        let mut cursor = 0;
        while cursor < data.len() {
            let vendor = u32_at(&data, cursor, big)?;
            let key = u32_at(&data, cursor + 4, big)?;
            let len = u32_at(&data, cursor + 8, big)? as usize;
            cursor += 12;
            let value = data.get(cursor..cursor.checked_add(len)?)?;
            if vendor == 0x03525650 && key == 3 && value.len() >= 2 {
                s.flip_x = value[0] == 1;
                s.flip_y = value[1] == 2;
            }
            cursor = cursor.checked_add(len)?;
        }
    }
    Some(s)
}
fn pvr2(f: &mut File, h: &[u8; 52], edge: u32) -> Option<Surface> {
    let n = |at| u32_at(h, at, false);
    if n(0)? != 52 || &h[44..48] != b"PVR!" || n(48)? > 1 {
        return None;
    }
    let (w, height) = (n(8)?, n(4)?);
    dimensions(w, height)?;
    let flags = n(16)?;
    if flags & (0x1000 | 0x4000) != 0 {
        return None;
    }
    let format = match flags & 255 {
        24 => Format::Pvrtc {
            two: true,
            opaque: n(40)? == 0,
        },
        25 => Format::Pvrtc {
            two: false,
            opaque: n(40)? == 0,
        },
        _ => {
            let bpp = n(24)?;
            if !matches!(bpp, 8 | 16 | 24 | 32) {
                return None;
            }
            let mut raw = Raw {
                names: [0; 4],
                bits: [0; 4],
                float: false,
                big: false,
            };
            let masks = [n(28)?, n(32)?, n(36)?, n(40)?];
            let mut entries: Vec<_> = masks
                .iter()
                .enumerate()
                .filter(|(_, v)| **v != 0)
                .map(|(i, &m)| (m.trailing_zeros(), i, m))
                .collect();
            entries.sort_unstable();
            let mut consumed = 0;
            for (at, (shift, index, mask)) in entries.iter().copied().enumerate() {
                let bits = mask.count_ones();
                if shift != consumed || (u64::from(mask) >> shift) != (1u64 << bits) - 1 {
                    return None;
                }
                raw.names[at] = b"rgba"[index];
                raw.bits[at] = bits as u8;
                consumed += bits;
            }
            if consumed != bpp {
                return None;
            }
            Format::Raw(raw)
        }
    };
    let selected = pick_level(
        w,
        height,
        level_count(w, height, n(12)?.checked_add(1)?)?,
        edge,
    );
    let mut offset = 52;
    for level in 0..=selected {
        let mut s = Surface::new(
            (w >> level).max(1),
            (height >> level).max(1),
            format,
            offset,
            0,
        );
        s.length = s.needed()?;
        s.unpacked = s.length;
        if level == selected {
            end(f, offset, s.length)?;
            return Some(s);
        }
        offset = offset.checked_add(s.length)?;
    }
    None
}
