//! First independent picture for MPEG program streams and MXF picture KLVs.
//! Decode only after both native paths declined the file. No audio or seeking.
use image::{Rgba, RgbaImage};
use std::io::Read;

const SEQUENCE: [u8; 4] = [0, 0, 1, 0xb3];

fn payload(packet: &[u8]) -> Option<&[u8]> {
    // MPEG-2 PES. Reject encrypted streams.
    if packet.first()? & 0xc0 == 0x80 {
        if packet[0] & 0x30 != 0 {
            return None;
        }
        return packet.get(3 + *packet.get(2)? as usize..);
    }
    // MPEG-1 stuffing followed by optional STD buffer and timestamp fields.
    let mut i = packet.iter().position(|&b| b != 0xff)?;
    if packet[i] & 0xc0 == 0x40 {
        i += 2
    }
    let length = match *packet.get(i)? {
        0x0f => 1,
        0x20..=0x2f => 5,
        0x30..=0x3f => 10,
        _ => return None,
    };
    packet.get(i + length..)
}

pub(super) fn program(input: &mut impl Read, edge: u32) -> Option<RgbaImage> {
    let mut buf = Vec::new();
    let mut video = Vec::new();
    let mut id = None;
    let mut pos = 0;
    let mut scan = 0;
    let mut pictures = 0;
    // Keep trailing bytes across reads. Stop as soon as the first I-picture
    // ends. The caller also caps total input at 8 MiB.
    loop {
        let n = input.take(64 << 10).read_to_end(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        if buf.starts_with(&SEQUENCE) {
            video.append(&mut buf);
            input
                .take((super::LIMIT - video.len()) as u64)
                .read_to_end(&mut video)
                .ok()?;
            break;
        }
        while pos + 6 <= buf.len() {
            if buf[pos..pos + 3] != [0, 0, 1] {
                pos += 1;
                continue;
            }
            let tag = buf[pos + 3];
            if tag == 0xba || tag < 0xbc {
                pos += 4;
                continue;
            }
            let len = u16::from_be_bytes([buf[pos + 4], buf[pos + 5]]) as usize;
            if len == 0 {
                return None;
            }
            let end = pos + 6 + len;
            if end > buf.len() {
                break;
            }
            if (0xe0..=0xef).contains(&tag) && *id.get_or_insert(tag) == tag {
                let data = payload(&buf[pos + 6..end])?;
                video.extend_from_slice(data);
                while scan + 4 <= video.len() {
                    if video[scan..scan + 4] == [0, 0, 1, 0] {
                        pictures += 1;
                        if pictures == 2 {
                            return picture(&video[..scan], edge);
                        }
                    }
                    scan += 1;
                }
            }
            pos = end;
        }
        buf.drain(..pos);
        pos = 0;
    }
    picture(&video, edge)
}

pub(super) fn picture(data: &[u8], edge: u32) -> Option<RgbaImage> {
    let start = data.windows(4).position(|w| w == SEQUENCE)?;
    let data = &data[start..];
    let begin = data.windows(4).position(|w| w == [0, 0, 1, 0])?;
    if begin < 12 || data.get(begin + 5)? & 0x38 != 8 {
        return None;
    }
    let end = data[begin + 4..]
        .windows(4)
        .position(|w| w[..3] == [0, 0, 1] && matches!(w[3], 0 | 0xb3 | 0xb7 | 0xb8))
        .map_or(data.len(), |i| begin + 4 + i);
    let frame = &data[..end];
    if frame[4..begin]
        .windows(5)
        .any(|w| w[..4] == [0, 0, 1, 0xb5] && w[4] >> 4 == 1)
    {
        let mut decoder = mpeg2::video::IntraDecoder::new();
        let f = decoder.decode(frame).ok()?;
        convert(
            edge,
            (f.y.width(), f.y.height()),
            (f.y.stride(), f.cb.stride()),
            [f.y.data(), f.cb.data(), f.cr.data()],
        )
    } else {
        let w = (usize::from(frame[4]) << 4) | usize::from(frame[5] >> 4);
        let h = (usize::from(frame[5] & 15) << 8) | usize::from(frame[6]);
        if w.min(h) == 0 || w * h > 4 << 20 {
            return None;
        }
        let mut decoder = plmpeg::Decoder::new();
        decoder.push(frame).ok()?;
        decoder.finish();
        if decoder.decode().ok()? != plmpeg::DecodeStatus::FrameReady {
            return None;
        }
        let f = decoder.frame()?;
        convert(
            edge,
            (f.width, f.height),
            (f.y.width, f.cb.width),
            [&f.y.data, &f.cb.data, &f.cr.data],
        )
    }
}
fn convert(
    edge: u32,
    (w, h): (usize, usize),
    (pitch, uv): (usize, usize),
    [y, cb, cr]: [&[u8]; 3],
) -> Option<RgbaImage> {
    if w.min(h) == 0
        || pitch < w
        || uv < w.div_ceil(2)
        || y.len() < pitch * h
        || cb.len().min(cr.len()) < uv * h.div_ceil(2)
    {
        return None;
    }
    let long = w.max(h);
    let scale = |v: usize| ((v * long.min(edge as usize) + long / 2) / long).max(1) as u32;
    let (tw, th) = (scale(w), scale(h));
    Some(RgbaImage::from_fn(tw, th, |i, j| {
        let x = i as usize * w / tw as usize;
        let row = j as usize * h / th as usize;
        let l = (y[row * pitch + x] as i32 - 16) * 298;
        let at = row / 2 * uv + x / 2;
        let (u, v) = (cb[at] as i32 - 128, cr[at] as i32 - 128);
        let channel = |c: i32| ((c + 128) >> 8).clamp(0, 255) as u8;
        Rgba([
            channel(l + 409 * v),
            channel(l - 100 * u - 208 * v),
            channel(l + 516 * u),
            255,
        ])
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn program_streams_produce_red_frames() {
        for file in ["red.mpg", "red.mpeg", "red.vob"] {
            let bytes = std::fs::read(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures")
                    .join(file),
            )
            .unwrap();
            let img = program(&mut bytes.as_slice(), 128).unwrap_or_else(|| panic!("{file}"));
            assert_eq!(img.width(), 128);
            let p = img.get_pixel(80, 40);
            assert!(p[0] > 235 && p[1] < 20 && p[2] < 20, "{file}: {p:?}");
            assert!(program(&mut &bytes[..75], 128).is_none());
        }
    }
}
