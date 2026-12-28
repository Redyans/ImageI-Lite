//! Small, read-only artwork previews. Never load a scene, run its scripts,
//! follow document-supplied paths, or search a directory for candidate images.
use base64::{engine::general_purpose::STANDARD, Engine};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use std::{
    fs::File,
    io::{BufReader, Cursor, Read, Seek, SeekFrom},
    os::windows::fs::MetadataExt,
    path::Path,
};

mod max;
mod scene;
#[cfg(test)]
mod tests;

const MIB: usize = 1024 * 1024;
const MAX_PAYLOAD: usize = 8 * MIB;
const MAX_PIXELS: u64 = 8 * MIB as u64;
type Preview = Option<RgbaImage>;

pub fn preview(path: &Path, edge: u32) -> Preview {
    let edge = edge.clamp(1, 4096);
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let mut file = local_file(path)?;
    match ext.as_str() {
        "psd" | "psb" => photoshop(&mut file, edge),
        "max" => max::preview(&mut file, edge),
        "ma" | "mb" => scene::maya(&mut file, edge),
        "blend" => scene::blender(&mut file, edge),
        "fbx" => scene::fbx(&mut file, edge),
        "glb" | "vrm" => scene::glb(&mut file, edge),
        "ai" | "eps" => illustrator(&mut file, edge),
        "obj" => None,
        _ => return None,
    }
    .or_else(|| sibling(path, matches!(ext.as_str(), "ma" | "mb"), edge))
}

// Do not hydrate offline or cloud-only sidecars, or open arbitrary link targets.
fn local_file(path: &Path) -> Option<File> {
    let meta = path.symlink_metadata().ok()?;
    const SKIP: u32 = 0x400 | 0x1000 | 0x40000 | 0x400000; // reparse, offline, recall
    if !meta.is_file() || meta.file_attributes() & SKIP != 0 {
        return None;
    }
    File::open(path).ok()
}

fn sibling(path: &Path, maya: bool, edge: u32) -> Preview {
    // At most one bounded read per actual candidate, and 8 MiB total.
    let mut allowance = MAX_PAYLOAD;
    let mut read = |p: &Path| {
        let f = local_file(p)?;
        let size = usize::try_from(f.metadata().ok()?.len()).ok()?;
        allowance = allowance.checked_sub(size)?;
        let raw = bytes(f, size)?;
        decode(&raw, edge).or_else(|| maya.then(|| scene::swatch(&raw, edge)).flatten())
    };
    if maya {
        let folder = path.parent()?.join(".mayaSwatches");
        if folder
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.file_attributes() & 0x400 == 0)
        {
            for stem in [path.file_name()?, path.file_stem()?] {
                let mut name = stem.to_owned();
                name.push(".swatch");
                if let Some(img) = read(&folder.join(name)) {
                    return Some(img);
                }
            }
        }
    }
    for suffix in ["png", "jpg", "webp"] {
        if let Some(img) = read(&path.with_added_extension(suffix)) {
            return Some(img);
        }
    }
    for suffix in ["preview.png", "preview.jpg", "png", "jpg", "jpeg", "webp"] {
        if let Some(img) = read(&path.with_extension(suffix)) {
            return Some(img);
        }
    }
    None
}

fn bytes(mut r: impl Read, len: usize) -> Option<Vec<u8>> {
    if len == 0 || len > MAX_PAYLOAD {
        return None;
    }
    let mut data = vec![0; len];
    r.read_exact(&mut data).ok()?;
    Some(data)
}

fn prefix(r: impl Read, len: usize) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    r.take(len.min(MAX_PAYLOAD) as u64)
        .read_to_end(&mut data)
        .ok()?;
    Some(data)
}

fn find(data: &[u8], key: &[u8]) -> Option<usize> {
    let mut start = 0;
    while let Some(i) = data.get(start..)?.iter().position(|&b| b == key[0]) {
        start += i;
        if data[start..].starts_with(key) {
            return Some(start);
        }
        start += 1;
    }
    None
}

fn le(b: &[u8], i: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(i..i.checked_add(4)?)?.try_into().ok()?) as usize)
}
fn be(b: &[u8], i: usize) -> Option<usize> {
    Some(u32::from_be_bytes(b.get(i..i.checked_add(4)?)?.try_into().ok()?) as usize)
}
fn short(b: &[u8], i: usize) -> Option<usize> {
    Some(u16::from_be_bytes(b.get(i..i.checked_add(2)?)?.try_into().ok()?) as usize)
}

fn fit(img: RgbaImage, edge: u32) -> RgbaImage {
    let (w, h) = img.dimensions();
    let long = w.max(h);
    if long <= edge {
        return img;
    }
    let scale = |v: u32| ((v * edge + long / 2) / long).max(1);
    image::imageops::thumbnail(&img, scale(w), scale(h))
}

fn decode(data: &[u8], edge: u32) -> Preview {
    if data.len() > MAX_PAYLOAD {
        return None;
    }
    let fmt = image::guess_format(data).ok()?;
    if !matches!(
        fmt,
        ImageFormat::Png
            | ImageFormat::Jpeg
            | ImageFormat::Bmp
            | ImageFormat::WebP
            | ImageFormat::Tiff
    ) {
        return None;
    }
    let mut r = ImageReader::with_format(Cursor::new(data), fmt);
    r.limits(limits());
    decoded(r.into_decoder().ok()?, edge)
}

fn limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(48 * MIB as u64);
    limits
}

fn decoded(mut decoder: impl ImageDecoder, edge: u32) -> Preview {
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    let mut limit = limits();
    limit.reserve(decoder.total_bytes()).ok()?;
    decoder.set_limits(limit).ok()?;
    let img = DynamicImage::from_decoder(decoder).ok()?;
    Some(if w.max(h) > edge {
        img.thumbnail(edge, edge).into_rgba8()
    } else {
        img.into_rgba8()
    })
}

fn base64_preview(data: &[u8], edge: u32) -> Preview {
    if data.len() > MAX_PAYLOAD {
        return None;
    }
    let mut text = Vec::new();
    let mut input = data;
    while let Some((&ch, rest)) = input.split_first() {
        input = rest;
        if ch.is_ascii_whitespace() {
            continue;
        }
        if ch == b'&' {
            let end = rest.iter().take(6).position(|&b| b == b';')?;
            if !matches!(&rest[..end], b"#xA" | b"#xD" | b"#10" | b"#13") {
                return None;
            }
            input = &rest[end + 1..];
        } else {
            text.push(ch);
        }
    }
    decode(&STANDARD.decode(text).ok()?, edge)
}

// PSD and PSB share the image resources section. Skip ICC profiles, layer
// data and other resources without allocating them, even on multi-GB files.
fn photoshop(f: &mut File, edge: u32) -> Preview {
    let mut r = BufReader::new(f);
    let mut head = [0; 30];
    r.read_exact(&mut head).ok()?;
    if !matches!(&head[..6], b"8BPS\0\x01" | b"8BPS\0\x02") {
        return None;
    }
    let mut pos = 30 + be(&head, 26)?;
    r.seek_relative((pos - 30) as i64).ok()?;
    let mut len = [0; 4];
    r.read_exact(&mut len).ok()?;
    pos += 4;
    let end = pos + be(&len, 0)?;
    for _ in 0..2048 {
        if pos + 12 > end {
            break;
        }
        let mut signature = [0; 7];
        r.read_exact(&mut signature).ok()?;
        if &signature[..4] != b"8BIM" {
            break;
        }
        let id = short(&signature, 4)?;
        let name = (1 + signature[6] as usize).next_multiple_of(2);
        r.seek_relative(name as i64 - 1).ok()?;
        r.read_exact(&mut len).ok()?;
        pos += 6 + name + 4;
        let size = be(&len, 0)?;
        if pos + size > end {
            return None;
        }
        if matches!(id, 1033 | 1036) && (29..=MAX_PAYLOAD).contains(&size) {
            let data = bytes(&mut r, size)?;
            let (w, h) = (be(&data, 4)?, be(&data, 8)?);
            let mut img = match be(&data, 0)? {
                1 => decode(data.get(28..)?, edge)?,
                0 if short(&data, 24)? == 24
                    && short(&data, 26)? == 1
                    && (1..=4096).contains(&w)
                    && (1..=4096).contains(&h) =>
                {
                    let stride = be(&data, 12)?;
                    if stride < w * 3 || stride * h > size - 28 {
                        return None;
                    }
                    let img = RgbaImage::from_fn(w as u32, h as u32, |x, y| {
                        let i = 28 + stride * y as usize + 3 * x as usize;
                        image::Rgba([data[i], data[i + 1], data[i + 2], 255])
                    });
                    fit(img, edge)
                }
                _ => return None,
            };
            // Photoshop 4 stored the old 1033 resource in BGR order.
            if id == 1033 {
                for p in img.pixels_mut() {
                    p.0.swap(0, 2);
                }
            }
            return Some(img);
        }
        let padded = size.next_multiple_of(2);
        r.seek_relative(padded as i64).ok()?;
        pos += padded;
    }
    None
}

fn illustrator(f: &mut File, edge: u32) -> Preview {
    let data = prefix(&mut *f, MIB)?;
    // Binary EPS preview offsets are absolute, independent of the PS body.
    if data.starts_with(b"\xc5\xd0\xd3\xc6") {
        let (offset, size) = (le(&data, 20)?, le(&data, 24)?);
        f.seek(SeekFrom::Start(offset as u64)).ok()?;
        return decode(&bytes(f, size)?, edge);
    }
    for tag in [b"<xmpGImg:image>".as_slice(), b"<xapGImg:image>"] {
        if let Some(at) = find(&data, tag) {
            let body = data.get(at + tag.len()..)?;
            return base64_preview(&body[..body.iter().position(|&b| b == b'<')?], edge);
        }
    }
    None
}
