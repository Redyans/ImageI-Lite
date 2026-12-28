//! Bounded fallback for local files without a native Windows demuxer. The
//! worker passes one AVC access unit to the system transform, never a URL.
mod mpeg;
use image::RgbaImage;
use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

const LIMIT: usize = 8 << 20;
const START: &[u8] = &[0, 0, 0, 1];
extern "C" {
    fn imagei_keyframe(
        packet: *const u8,
        len: u32,
        edge: u32,
        rgba: *mut u8,
        w: *mut u32,
        h: *mut u32,
    ) -> i32;
}

pub(crate) fn preview(path: &Path, edge: u32) -> Option<RgbaImage> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if !(1..=2560).contains(&edge)
        || !matches!(
            ext.as_str(),
            "flv" | "ts" | "m2ts" | "mxf" | "mpg" | "mpeg" | "vob"
        )
    {
        return None;
    }
    let mut input = BufReader::new(File::open(path).ok()?.take(LIMIT as u64));
    let frame = match ext.as_str() {
        "mpg" | "mpeg" | "vob" => return mpeg::program(&mut input, edge),
        "flv" => flv(&mut input)?,
        "ts" | "m2ts" => transport(&mut input)?,
        "mxf" => {
            let value = picture(&mut input)?;
            if value.starts_with(&[255, 216, 255]) {
                let mut reader = image::ImageReader::with_format(
                    std::io::Cursor::new(value),
                    image::ImageFormat::Jpeg,
                );
                let mut limits = image::Limits::default();
                limits.max_alloc = Some(64 << 20);
                limits.max_image_width = Some(8192);
                limits.max_image_height = Some(8192);
                reader.limits(limits);
                let image = reader.decode().ok()?;
                return Some(
                    if image.width().max(image.height()) > edge {
                        image.thumbnail(edge, edge)
                    } else {
                        image
                    }
                    .into_rgba8(),
                );
            }
            if value.starts_with(&[0, 0, 1, 0xb3]) {
                return mpeg::picture(&value, edge);
            }
            annex_b(&value)?
        }
        _ => return None,
    };
    decode(&frame, edge)
}

fn decode(frame: &[u8], edge: u32) -> Option<RgbaImage> {
    if frame.len() > LIMIT || !(1..=2560).contains(&edge) {
        return None;
    }
    let mut out = vec![0; edge as usize * edge as usize * 4];
    let (mut width, mut height) = (0, 0);
    // SAFETY: the decoder only writes the returned tightly packed RGBA
    // rectangle within edge * edge. Both buffers outlive this call.
    let ok = unsafe {
        imagei_keyframe(
            frame.as_ptr(),
            frame.len() as u32,
            edge,
            out.as_mut_ptr(),
            &mut width,
            &mut height,
        )
    };
    if ok == 0 || width.min(height) == 0 || width.max(height) > edge {
        return None;
    }
    out.truncate((width * height * 4) as usize);
    RgbaImage::from_raw(width, height, out)
}
fn read<const N: usize>(r: &mut impl Read) -> Option<[u8; N]> {
    let mut b = [0; N];
    r.read_exact(&mut b).ok()?;
    Some(b)
}
fn skip(r: &mut impl Read, n: usize) -> Option<()> {
    (n <= LIMIT && std::io::copy(&mut r.take(n as u64), &mut std::io::sink()).ok()? == n as u64)
        .then_some(())
}
fn number(b: &[u8]) -> usize {
    b.iter().fold(0, |v, n| (v << 8) | usize::from(*n))
}
fn nal(b: &mut &[u8], size: usize, out: &mut Vec<u8>) -> Option<u8> {
    let n = number(b.get(..size)?);
    let bytes = b.get(size..size + n)?;
    let kind = bytes.first()? & 31;
    if out.len() + n + 4 > LIMIT {
        return None;
    }
    out.extend_from_slice(START);
    out.extend_from_slice(bytes);
    *b = &b[size + n..];
    Some(kind)
}
fn flv(r: &mut impl Read) -> Option<Vec<u8>> {
    let head = read::<9>(r)?;
    if &head[..4] != b"FLV\x01" || head[4] & 1 == 0 {
        return None;
    }
    skip(r, number(&head[5..]).checked_sub(9)? + 4)?;
    let mut out = Vec::new();
    let mut width = 0;
    for _ in 0..2048 {
        let tag = read::<11>(r)?;
        let size = number(&tag[1..4]);
        if tag[0] != 9 || size < 6 {
            skip(r, size + 4)?;
            continue;
        }
        let video = read::<5>(r)?;
        if video[0] != 0x17 || video[1] > 1 {
            skip(r, size - 5 + 4)?;
            continue;
        }
        if size > LIMIT {
            return None;
        }
        let mut bytes = vec![0; size - 5];
        r.read_exact(&mut bytes).ok()?;
        if number(&read::<4>(r)?) != size + 11 {
            return None;
        }
        if video[1] == 0 {
            // AVCDecoderConfigurationRecord contains SPS/PPS in two lists.
            if bytes.len() < 7 || bytes[0] != 1 {
                return None;
            }
            width = (bytes[4] & 3) as usize + 1;
            let mut rest = &bytes[6..];
            out.clear();
            let count = bytes[5] & 31;
            if count == 0 {
                return None;
            }
            for _ in 0..count {
                if nal(&mut rest, 2, &mut out)? != 7 {
                    return None;
                }
            }
            let (&count, mut rest) = rest.split_first()?;
            if count == 0 {
                return None;
            }
            for _ in 0..count {
                if nal(&mut rest, 2, &mut out)? != 8 {
                    return None;
                }
            }
        } else if width != 0 {
            let mut rest = &bytes[..];
            let mut idr = false;
            for _ in 0..4096 {
                if rest.is_empty() {
                    return idr.then_some(out);
                }
                idr |= nal(&mut rest, width, &mut out)? == 5;
            }
            return None;
        }
    }
    None
}

// Collect the first video PES across adaptation fields. Skip other PIDs
// and reject scrambled packets or discontinuities, never splice streams.
fn transport(r: &mut impl Read) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    let mut selected = None;
    let mut counter = None;
    let first = read::<5>(r)?;
    let offset = if first[0] == 0x47 {
        0
    } else if first[4] == 0x47 {
        4
    } else {
        return None;
    };
    let mut packet = [0u8; 192];
    packet[..5].copy_from_slice(&first);
    r.read_exact(&mut packet[5..188 + offset]).ok()?;
    for _ in 0..LIMIT / 188 {
        let p = &packet[offset..188 + offset];
        if p[0] != 0x47 {
            return None;
        }
        let pid = number(&p[1..3]) & 0x1fff;
        if p[3] & 16 != 0 && selected.is_none_or(|v| v == pid) {
            let start = if p[3] & 32 != 0 { 5 + p[4] as usize } else { 4 };
            let payload = p.get(start..)?;
            if p[1] & 64 != 0
                && payload.starts_with(&[0, 0, 1])
                && matches!(payload.get(3), Some(0xe0..=0xef))
            {
                if !data.is_empty() {
                    break;
                }
                selected = Some(pid);
                data.extend_from_slice(payload.get(9 + *payload.get(8)? as usize..)?);
            } else if selected.is_some() {
                if p[1] & 64 != 0 {
                    return None;
                }
                data.extend_from_slice(payload);
            }
            if selected.is_some() {
                if p[1] & 128 != 0 || p[3] & 192 != 0 || counter.is_some_and(|v| v != p[3] & 15) {
                    return None;
                }
                counter = Some((p[3] + 1) & 15);
            }
        }
        if r.read_exact(&mut packet[..188 + offset]).is_err() {
            break;
        }
    }
    annex_b(&data)
}

// Read only picture essence KLVs. Do not treat arbitrary header metadata,
// sound essence, or unrelated embedded objects as video frames.
fn picture(r: &mut impl Read) -> Option<Vec<u8>> {
    for _ in 0..4096 {
        let k = read::<16>(r)?;
        if k[..4] != [6, 14, 43, 52] {
            return None;
        }
        let [b] = read::<1>(r)?;
        let len = if b < 128 {
            b as usize
        } else {
            let n = (b & 127) as usize;
            if !(1..=8).contains(&n) {
                return None;
            }
            let mut bytes = [0; 8];
            r.read_exact(&mut bytes[..n]).ok()?;
            number(&bytes[..n])
        };
        if k[4..7] == [1, 2, 1] && k[8..13] == [13, 1, 3, 1, 0x15] {
            let mut value = Vec::new();
            r.take(len.min(LIMIT) as u64).read_to_end(&mut value).ok()?;
            return Some(value);
        }
        skip(r, len)?;
    }
    None
}

fn annex_b(data: &[u8]) -> Option<Vec<u8>> {
    let mut sps = false;
    let mut pps = false;
    let mut idr = false;
    let mut offset = 0;
    let mut end = data.len();
    let mut units = 0;
    while let Some(i) = data.get(offset..)?.windows(3).position(|w| w == [0, 0, 1]) {
        let start = offset + i;
        offset = start + 3;
        let kind = data.get(offset)? & 31;
        if idr && kind != 5 {
            end = start;
            break;
        }
        units += 1;
        if units > 4096 {
            return None;
        }
        match kind {
            7 => sps = true,
            8 => pps = true,
            5 => idr = true,
            _ => {}
        }
    }
    (sps && pps && idr).then(|| data[..end].to_vec())
}

#[cfg(test)]
mod tests;
