//! Bounded, read-only extraction of camera-saved JPEG previews. Sensor data
//! is left to the optional Windows RAW codec in the caller.
use image::{metadata::Orientation, DynamicImage, ImageDecoder, RgbaImage};
use std::{
    collections::HashSet,
    fs::File,
    io::{Cursor, Read, Seek, SeekFrom},
    os::windows::fs::MetadataExt,
    path::Path,
};

const MIB: usize = 1024 * 1024;
const MAX_JPEG: usize = 32 * MIB;
const MAX_PIXELS: u64 = 32 * MIB as u64;
const MAX_METADATA: usize = 2 * MIB;
const MAX_CANDIDATES: usize = 24;

struct Input {
    file: File,
    length: u64,
    remaining: usize,
}
impl Input {
    fn read(&mut self, offset: u64, length: usize) -> Option<Vec<u8>> {
        if offset.checked_add(length as u64)? > self.length || length > self.remaining {
            return None;
        }
        self.remaining -= length;
        self.file.seek(SeekFrom::Start(offset)).ok()?;
        let mut bytes = vec![0; length];
        self.file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }
}

#[derive(Clone, Copy)]
struct Jpeg {
    offset: u64,
    length: usize,
    width: u32,
    height: u32,
    orientation: u16,
}

/// edge == 0 returns the largest bounded camera preview. It is not RAW
/// development and its dimensions can be smaller than the sensor image.
pub(crate) fn decode(path: &Path, edge: u32) -> Option<RgbaImage> {
    if edge > 16384 {
        return None;
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(ext.as_str(), "cr2" | "cr3" | "nef" | "arw" | "dng" | "raf") {
        return None;
    }
    let metadata = path.symlink_metadata().ok()?;
    if !metadata.is_file()
        || metadata.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) != 0
    {
        return None;
    }
    let mut input = Input {
        file: File::open(path).ok()?,
        length: metadata.len(),
        remaining: MAX_METADATA,
    };
    let mut candidates = Vec::new();
    let orientation = if ext == "raf" {
        let header = input.read(0, 92)?;
        if !header.starts_with(b"FUJIFILMCCD-RAW ") {
            return None;
        }
        let offset = be32(&header, 84)?;
        let length = be32(&header, 88)?;
        candidate(&mut input, &mut candidates, offset as u64, length as u64, 0);
        0
    } else if ext == "cr3" {
        let header = input.read(0, 16)?;
        if header.get(4..8)? != b"ftyp" {
            return None;
        }
        let length = input.length;
        let mut boxes = 0;
        atoms(&mut input, &mut candidates, 0, length, 0, &mut boxes);
        0
    } else {
        let mut visited = HashSet::new();
        tiff(&mut input, &mut candidates, 0, None, &mut visited, 0).unwrap_or(0)
    };
    // Choose the smallest preview that meets this request, falling back to
    // the largest available one. Probe headers before decoding any pixels.
    candidates.sort_by_key(|p| {
        let pixels = u64::from(p.width) * u64::from(p.height);
        if edge > 0 && p.width.max(p.height) >= edge {
            (0, pixels)
        } else {
            (1, u64::MAX - pixels)
        }
    });
    input.remaining = 48 * MIB;
    for preview in candidates.into_iter().take(3) {
        let Some(bytes) = input.read(preview.offset, preview.length) else {
            continue;
        };
        if let Some(image) = jpeg(
            &bytes,
            edge,
            if preview.orientation != 0 {
                preview.orientation
            } else {
                orientation
            },
        ) {
            return Some(image);
        }
    }
    None
}

fn jpeg(bytes: &[u8], edge: u32, fallback: u16) -> Option<RgbaImage> {
    let mut decoder = image::codecs::jpeg::JpegDecoder::new(Cursor::new(bytes)).ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(128 * MIB as u64);
    decoder.set_limits(limits).ok()?;
    // An embedded JPEG's EXIF orientation takes precedence over its outer
    // TIFF, so a camera that already rotated its preview is not rotated twice.
    let orientation = jpeg_orientation(bytes)
        .and_then(Orientation::from_exif)
        .or_else(|| Orientation::from_exif(fallback as u8))
        .unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    Some(if edge > 0 && w.max(h) > edge {
        image.thumbnail(edge, edge).into_rgba8()
    } else {
        image.into_rgba8()
    })
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn candidate(input: &mut Input, list: &mut Vec<Jpeg>, offset: u64, length: u64, orientation: u16) {
    if list.len() >= MAX_CANDIDATES
        || length < 4
        || length > MAX_JPEG as u64
        || offset
            .checked_add(length)
            .is_none_or(|end| end > input.length)
        || list.iter().any(|p| p.offset == offset)
    {
        return;
    }
    let Some(header) = input.read(offset, (length as usize).min(65536)) else {
        return;
    };
    if let Some((width, height)) = jpeg_dimensions(&header) {
        if u64::from(width) * u64::from(height) <= MAX_PIXELS {
            list.push(Jpeg {
                offset,
                length: length as usize,
                width,
                height,
                orientation,
            });
        }
    }
}

fn jpeg_segments(bytes: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    let mut at = if bytes.starts_with(&[255, 216]) {
        2
    } else {
        bytes.len()
    };
    std::iter::from_fn(move || {
        if *bytes.get(at)? != 255 {
            return None;
        }
        while bytes.get(at) == Some(&255) {
            at += 1
        }
        let marker = *bytes.get(at)?;
        at += 1;
        if matches!(marker, 0 | 0xd8..=0xda) {
            at = bytes.len();
            return None;
        }
        let size = u16::from_be_bytes(bytes.get(at..at.checked_add(2)?)?.try_into().ok()?) as usize;
        if size < 2 {
            at = bytes.len();
            return None;
        }
        let data = bytes.get(at + 2..at.checked_add(size)?)?;
        at += size;
        Some((marker, data))
    })
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    for (marker, data) in jpeg_segments(bytes) {
        if matches!(marker, 0xc0..=0xc3) {
            // Lossless JPEG sensor strips must not be interpreted as a color
            // preview. Accept standard 8-bit baseline/extended/progressive.
            if marker == 0xc3 || data.first() != Some(&8) {
                return None;
            }
            let h = u16::from_be_bytes(data.get(1..3)?.try_into().ok()?) as u32;
            let w = u16::from_be_bytes(data.get(3..5)?.try_into().ok()?) as u32;
            return (w > 0 && h > 0).then_some((w, h));
        }
    }
    None
}

#[derive(Clone, Copy)]
struct Endian(bool);
impl Endian {
    fn short(self, data: &[u8], at: usize) -> Option<u16> {
        let b = data.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if self.0 {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    }
    fn word(self, data: &[u8], at: usize) -> Option<u32> {
        let b = data.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if self.0 {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
    }
}
fn tiff_header(header: &[u8]) -> Option<(Endian, u64)> {
    let endian = match header.get(..4)? {
        b"II*\0" => Endian(true),
        b"MM\0*" => Endian(false),
        _ => return None,
    };
    Some((endian, endian.word(header, 4)? as u64))
}

fn jpeg_orientation(bytes: &[u8]) -> Option<u8> {
    for (marker, data) in jpeg_segments(bytes) {
        if marker != 0xe1 || !data.starts_with(b"Exif\0\0") {
            continue;
        }
        let data = &data[6..];
        let (endian, offset) = tiff_header(data)?;
        let offset = usize::try_from(offset).ok()?;
        let count = usize::from(endian.short(data, offset)?).min(512);
        for i in 0..count {
            let row = offset.checked_add(2 + 12 * i)?;
            if endian.short(data, row)? == 274
                && endian.short(data, row + 2)? == 3
                && endian.word(data, row + 4)? == 1
            {
                let value = endian.short(data, row + 8)?;
                return (1..=8).contains(&value).then_some(value as u8);
            }
        }
    }
    None
}

fn values(input: &mut Input, endian: Endian, base: u64, entry: &[u8]) -> Option<Vec<u64>> {
    let kind = endian.short(entry, 2)?;
    let count = usize::try_from(endian.word(entry, 4)?).ok()?;
    if count == 0 || count > 64 {
        return None;
    }
    let unit = match kind {
        3 => 2,
        4 | 13 => 4,
        _ => return None,
    };
    let len = count.checked_mul(unit)?;
    let data = if len <= 4 {
        entry.get(8..8 + len)?.to_vec()
    } else {
        input.read(base.checked_add(endian.word(entry, 8)? as u64)?, len)?
    };
    (0..count)
        .map(|i| {
            if unit == 2 {
                endian.short(&data, i * unit).map(u64::from)
            } else {
                endian.word(&data, i * unit).map(u64::from)
            }
        })
        .collect()
}

fn tiff(
    input: &mut Input,
    list: &mut Vec<Jpeg>,
    base: u64,
    first: Option<u64>,
    visited: &mut HashSet<(u64, u64)>,
    depth: usize,
) -> Option<u16> {
    if depth > 5 || visited.len() >= 48 {
        return None;
    }
    let (endian, head) = tiff_header(&input.read(base, 8)?)?;
    let mut todo = vec![first.unwrap_or(head)];
    let mut orientation = 0;
    while let Some(offset) = todo.pop() {
        if offset == 0 || visited.len() >= 48 || !visited.insert((base, offset)) {
            continue;
        }
        let at = base.checked_add(offset)?;
        let n = usize::from(endian.short(&input.read(at, 2)?, 0)?);
        if n > 1024 {
            continue;
        }
        let entries = input.read(at.checked_add(2)?, n.checked_mul(12)?.checked_add(4)?)?;
        let mut jpeg_offset = None;
        let mut jpeg_length = None;
        let mut strips = None;
        let mut sizes = None;
        let mut compression = 0;
        let mut photo = 0;
        let mut local_orientation = 0;
        for entry in entries[..n * 12].chunks_exact(12) {
            let tag = endian.short(entry, 0)?;
            if tag == 37500 && endian.word(entry, 4)? >= 18 {
                let maker = base.checked_add(endian.word(entry, 8)? as u64)?;
                if let Some(header) = input.read(maker, 18) {
                    if header.starts_with(b"Nikon\0\x02") {
                        // Nikon type-3 MakerNotes contain their own TIFF base.
                        let _ = tiff(input, list, maker + 10, None, visited, depth + 1);
                    }
                }
                continue;
            }
            if !matches!(
                tag,
                259 | 262 | 273 | 274 | 279 | 330 | 513 | 514 | 34665 | 17
            ) {
                continue;
            }
            let Some(v) = values(input, endian, base, entry) else {
                continue;
            };
            match tag {
                259 => compression = v[0],
                262 => photo = v[0],
                273 => strips = Some(v),
                279 => sizes = Some(v),
                274 if (1..=8).contains(&v[0]) => local_orientation = v[0] as u16,
                513 => jpeg_offset = Some(v[0]),
                514 => jpeg_length = Some(v[0]),
                330 | 34665 => todo.extend(v.into_iter().take(16)),
                17 if base > 0 => todo.extend(v.into_iter().take(1)),
                _ => {}
            }
        }
        if orientation == 0 {
            orientation = local_orientation
        }
        if let (Some(offset), Some(length)) = (jpeg_offset, jpeg_length) {
            if let Some(offset) = base.checked_add(offset) {
                candidate(input, list, offset, length, local_orientation);
            }
        }
        if matches!(compression, 6 | 7) && matches!(photo, 0 | 2 | 6) {
            if let (Some(offsets), Some(sizes)) = (strips, sizes) {
                if offsets.len() == 1 && sizes.len() == 1 {
                    if let Some(offset) = base.checked_add(offsets[0]) {
                        candidate(input, list, offset, sizes[0], local_orientation);
                    }
                }
            }
        }
        if let Some(next) = endian.word(&entries, n * 12) {
            if next != 0 {
                todo.push(next as u64)
            }
        }
    }
    Some(orientation)
}

fn atoms(
    input: &mut Input,
    list: &mut Vec<Jpeg>,
    mut at: u64,
    end: u64,
    depth: usize,
    count: &mut usize,
) {
    if depth > 8 {
        return;
    }
    while at.checked_add(8).is_some_and(|n| n <= end) && *count < 512 {
        *count += 1;
        let Some(header) = input.read(at, 8) else {
            return;
        };
        let mut size = be32(&header, 0).unwrap_or(0) as u64;
        let mut head = 8;
        if size == 1 {
            let Some(large) = input.read(at + 8, 8) else {
                return;
            };
            size = u64::from_be_bytes(large.try_into().unwrap());
            head = 16;
        } else if size == 0 {
            size = end - at
        }
        let Some(next) = at.checked_add(size).filter(|n| *n <= end && size >= head) else {
            return;
        };
        let body = at + head;
        match &header[4..8] {
            b"THMB" | b"PRVW" => {
                let len = ((next - body) as usize).min(96);
                if let Some(data) = input.read(body, len) {
                    if let Some(i) = data.windows(3).position(|b| b == [255, 216, 255]) {
                        candidate(input, list, body + i as u64, next - body - i as u64, 0);
                    }
                }
            }
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => {
                atoms(input, list, body, next, depth + 1, count)
            }
            b"uuid" if next - body >= 16 => {
                // Canon metadata and preview UUID containers. Skip the UUID
                // then parse its children. Unknown payload fails immediately.
                atoms(input, list, body + 16, next, depth + 1, count);
            }
            b"CMT1" => {
                let mut visited = HashSet::new();
                let _ = tiff(input, list, body, None, &mut visited, 0);
            }
            _ => {}
        }
        at = next;
    }
}

#[cfg(test)]
#[path = "camera/tests.rs"]
mod tests;
