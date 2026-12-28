//! Scene formats only contribute explicitly saved thumbnails. In particular
//! GLB and FBX textures are never interpreted as pictures of the scene.
use super::*;

pub(super) fn blender(f: &mut File, edge: u32) -> Preview {
    let mut magic = [0; 2];
    f.read_exact(&mut magic).ok()?;
    f.rewind().ok()?;
    let input = BufReader::new(f.take(MAX_PAYLOAD as u64));
    if magic == [0x1f, 0x8b] {
        blend_header(flate2::read::GzDecoder::new(input), edge)
    } else {
        blend_header(input, edge)
    }
}

fn blend_header(mut r: impl Read, edge: u32) -> Preview {
    let head = bytes(&mut r, 12)?;
    if !head.starts_with(b"BLENDER") {
        return None;
    }
    // Blender 5's format 01 uses a 17-byte file header and LargeBHead8.
    // Only the leading REND and TEST blocks are needed in either format.
    let block_size = match head[7] {
        b'-' => 24,
        b'_' => 20,
        b'1' if &head[7..] == b"17-01" => {
            let version = bytes(&mut r, 5)?;
            if version[0] != b'v' || !version[1..].iter().all(u8::is_ascii_digit) {
                return None;
            }
            32
        }
        _ => return None,
    };
    let word = match head[8] {
        b'7' if block_size == 32 => le,
        b'v' => le,
        b'V' => be,
        _ => return None,
    };
    for _ in 0..8 {
        let block = bytes(&mut r, block_size)?;
        let len = if block_size == 32 {
            usize::try_from(u64::from_le_bytes(block[16..24].try_into().ok()?)).ok()?
        } else {
            word(&block, 4)?
        };
        match &block[..4] {
            b"REND" if len <= 4096 => {
                bytes(&mut r, len)?;
            }
            b"TEST" => {
                let info = bytes(&mut r, 8)?;
                let (w, h) = (word(&info, 0)?, word(&info, 4)?);
                if w.max(h) > 4096 || len != w * h * 4 + 8 {
                    return None;
                }
                let mut img = RgbaImage::from_raw(w as u32, h as u32, bytes(r, len - 8)?)?;
                image::imageops::flip_vertical_in_place(&mut img);
                return Some(fit(img, edge));
            }
            _ => return None,
        }
    }
    None
}

pub(super) fn maya(f: &mut File, edge: u32) -> Preview {
    // Maya has no mandatory scene thumbnail. Look only in the metadata
    // prefix for PNG/JPEG swatches or explicit fileInfo base64 thumbnails.
    let data = prefix(f, MIB)?;
    for tag in [b"thumbnail".as_slice(), b"Thumbnail", b"preview", b"THUM"] {
        let Some(at) = find(&data, tag) else { continue };
        let body = &data[at + tag.len()..];
        let head = &body[..body.len().min(128)];
        for prefix in [b"iVBORw0KGgo".as_slice(), b"/9j/"] {
            if let Some(i) = find(head, prefix) {
                let value = &body[i..];
                let end = value
                    .iter()
                    .position(|&b| matches!(b, b'"' | 0 | b';'))
                    .unwrap_or(value.len());
                if let Some(img) = base64_preview(&value[..end], edge) {
                    return Some(img);
                }
            }
        }
        for sig in [b"\x89PNG\r\n\x1a\n".as_slice(), b"\xff\xd8\xff"] {
            if let Some(i) = find(head, sig) {
                if let Some(img) = decode(&body[i..], edge) {
                    return Some(img);
                }
            }
        }
    }
    None
}

// 8-bit RGB(A) Maya IFF tiles, uncompressed or channel-planar RLE.
pub(super) fn swatch(data: &[u8], edge: u32) -> Preview {
    if !data.starts_with(b"FOR4") || data.get(8..12)? != b"CIMG" {
        return None;
    }
    let head = data.get(find(data, b"TBHD")? + 8..)?;
    let (w, h) = (be(head, 0)?, be(head, 4)?);
    let flags = be(head, 12)?;
    let channels = if flags & 2 != 0 { 4 } else { 3 };
    if w.min(h) == 0
        || w.max(h) > 2048
        || flags & 1 == 0
        || short(head, 16)? != 0
        || be(head, 20)? > 1
    {
        return None;
    }
    let count = short(head, 18)?;
    if !(1..=4096).contains(&count) {
        return None;
    }
    let mut img = RgbaImage::from_pixel(w as u32, h as u32, image::Rgba([0, 0, 0, 255]));
    let mut buf = data.get(find(data, b"TBMP")? + 4..)?;
    let mut left = w * h;
    for _ in 0..count {
        if !buf.starts_with(b"RGBA") {
            return None;
        }
        let size = be(buf, 4)?;
        let chunk = buf.get(8..8 + size)?;
        let (x0, y0, x1, y1) = (
            short(chunk, 0)?,
            short(chunk, 2)?,
            short(chunk, 4)?,
            short(chunk, 6)?,
        );
        if x1 >= w || y1 >= h || x0 > x1 || y0 > y1 {
            return None;
        }
        let tw = x1 + 1 - x0;
        let pixels = tw * (y1 + 1 - y0);
        left = left.checked_sub(pixels)?;
        let mut raw = chunk.get(8..)?;
        let mut tile = Vec::new();
        let compressed = raw.len() < pixels * channels;
        if compressed {
            while tile.len() < pixels * channels {
                let n = *raw.first()?;
                raw = &raw[1..];
                let amount = (n as usize & 127) + 1;
                if tile.len() + amount > pixels * channels {
                    return None;
                }
                if n & 128 != 0 {
                    tile.resize(tile.len() + amount, *raw.first()?);
                    raw = &raw[1..];
                } else {
                    tile.extend_from_slice(raw.get(..amount)?);
                    raw = &raw[amount..];
                }
            }
            raw = &tile;
        }
        for i in 0..pixels {
            let p = img.get_pixel_mut((x0 + i % tw) as u32, (h - 1 - y0 - i / tw) as u32);
            for c in 0..channels {
                p.0[channels - 1 - c] = raw[if compressed {
                    c * pixels + i
                } else {
                    i * channels + c
                }];
            }
        }
        buf = buf.get(8 + size.next_multiple_of(4)..)?;
    }
    (left == 0).then(|| fit(img, edge))
}

pub(super) fn fbx(f: &mut File, edge: u32) -> Preview {
    let data = prefix(f, MIB)?;
    let at = find(&data, b"Thumbnail")?;
    let tail = &data[at + 9..];
    let pixels = if data.starts_with(b"Kaydara FBX Binary  ") {
        // Binary FBX may use a raw blob or an integer array. The thumbnail
        // is stored near FBXHeaderExtension, ahead of the geometry records.
        let image = find(tail, b"\x05Image")?;
        if image > 1024 {
            return None;
        }
        let attr = tail.get(image + 6..)?;
        match attr.first()? {
            b'R' => attr.get(5..5 + le(attr, 1)?)?.to_vec(),
            b'i' | b'b' | b'c' => {
                let stride = if attr[0] == b'i' { 4 } else { 1 };
                let len = le(attr, 1)? * stride;
                if len > 256 * 256 * 4 * 4 {
                    return None;
                }
                let src = attr.get(13..13 + le(attr, 9)?)?;
                let array = match le(attr, 5)? {
                    0 if src.len() == len => src.to_vec(),
                    1 => bytes(flate2::read::ZlibDecoder::new(src), len)?,
                    _ => return None,
                };
                array.into_iter().step_by(stride).collect()
            }
            _ => return None,
        }
    } else {
        let at = find(tail, b"Image:")?;
        if at > 1024 {
            return None;
        }
        let s = tail.get(at + 6..)?;
        let s = std::str::from_utf8(s.get(..find(s, b"}")?)?).ok()?;
        s.split_once("a:")
            .map_or(s, |(_, v)| v)
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(256 * 256 * 4 + 1)
            .map(|t| t.parse::<u8>().ok())
            .collect::<Option<Vec<_>>>()?
    };
    if let Some(img) = decode(&pixels, edge) {
        return Some(img);
    }
    for n in [64, 128, 256] {
        if pixels.len() == n * n * 4 || pixels.len() == n * n * 3 {
            let stride = pixels.len() / (n * n);
            let img = RgbaImage::from_fn(n as u32, n as u32, |x, y| {
                let p = &pixels[(x as usize + y as usize * n) * stride..];
                image::Rgba([p[0], p[1], p[2], if stride == 4 { p[3] } else { 255 }])
            });
            return Some(fit(img, edge));
        }
    }
    None
}

pub(super) fn glb(f: &mut File, edge: u32) -> Preview {
    let head = bytes(&mut *f, 20)?;
    let len = le(&head, 12)?;
    if !head.starts_with(b"glTF\x02\0\0\0") || &head[16..20] != b"JSON" || len > MIB {
        return None;
    }
    let json: serde_json::Value = serde_json::from_slice(&bytes(&mut *f, len)?).ok()?;
    let images = json["images"].as_array()?;
    // VRM 1.0 uses an image index while VRM 0.x uses a texture index.
    let index = |v: &serde_json::Value| usize::try_from(v.as_u64()?).ok();
    let idx = index(&json["extensions"]["VRMC_vrm"]["meta"]["thumbnailImage"])
        .or_else(|| index(&json["asset"]["extras"]["thumbnail"]))
        .or_else(|| {
            index(
                &json["textures"][index(&json["extensions"]["VRM"]["meta"]["texture"])?]["source"],
            )
        })
        .or_else(|| {
            images.iter().position(|entry| {
                entry["name"].as_str().is_some_and(|s| {
                    s.eq_ignore_ascii_case("thumbnail") || s.eq_ignore_ascii_case("preview")
                })
            })
        })?;
    let item = images.get(idx)?;
    if let Some(uri) = item["uri"].as_str() {
        let (mime, data) = uri.split_once(";base64,")?;
        if !matches!(
            mime,
            "data:image/png" | "data:image/jpeg" | "data:image/webp"
        ) {
            return None;
        }
        return base64_preview(data.as_bytes(), edge);
    }
    let view = &json["bufferViews"][index(&item["bufferView"])?];
    let bin = bytes(&mut *f, 8)?;
    if index(&view["buffer"])? != 0 || &bin[4..8] != b"BIN\0" {
        return None;
    }
    let offset = index(&view["byteOffset"]).unwrap_or(0);
    let size = index(&view["byteLength"])?;
    if offset.checked_add(size)? > le(&bin, 0)? {
        return None;
    }
    f.seek(SeekFrom::Current(offset as i64)).ok()?;
    decode(&bytes(f, size)?, edge)
}
