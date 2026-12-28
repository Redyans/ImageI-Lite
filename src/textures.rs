//! Bounded previews for GPU texture containers. Read only the chosen mip and
//! sampled block rows. The first face/layer is displayed for arrays and cubes.
use image::{Rgba, RgbaImage};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

#[path = "textures/formats.rs"]
mod formats;
#[path = "textures/headers.rs"]
mod headers;
use formats::Format;

const MAX_SOURCE_SIDE: u32 = 1 << 20;
const MAX_OUTPUT_PIXELS: u64 = 32 * 1024 * 1024;
const MAX_PAYLOAD: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy)]
struct Surface {
    width: u32,
    height: u32,
    format: Format,
    offset: u64,
    length: u64,
    unpacked: u64,
    compression: u32,
    row_alignment: usize,
    flip_x: bool,
    flip_y: bool,
    swizzle: [u8; 4],
}
impl Surface {
    fn new(width: u32, height: u32, format: Format, offset: u64, length: u64) -> Self {
        Self {
            width,
            height,
            format,
            offset,
            length,
            unpacked: length,
            compression: 0,
            row_alignment: 1,
            flip_x: false,
            flip_y: false,
            swizzle: *b"rgba",
        }
    }
    fn row_bytes(&self) -> Option<usize> {
        let (bw, _, bytes) = self.format.block();
        let n = usize::try_from(self.width)
            .ok()?
            .div_ceil(bw)
            .checked_mul(bytes)?;
        n.checked_add(self.row_alignment - 1)
            .map(|v| v / self.row_alignment * self.row_alignment)
    }
    fn needed(&self) -> Option<u64> {
        if let Format::Pvrtc { two, .. } = self.format {
            return Some(
                u64::from(self.width.max(if two { 16 } else { 8 })) * u64::from(self.height.max(8))
                    / if two { 4 } else { 2 },
            );
        }
        Some(
            self.row_bytes()? as u64
                * u64::from(self.height.div_ceil(self.format.block().1 as u32)),
        )
    }
}

fn read_at(f: &mut File, offset: u64, bytes: &mut [u8]) -> Option<()> {
    f.seek(SeekFrom::Start(offset)).ok()?;
    f.read_exact(bytes).ok()
}
fn bytes_at(f: &mut File, offset: u64, length: u64) -> Option<Vec<u8>> {
    if length > MAX_PAYLOAD || offset.checked_add(length)? > f.metadata().ok()?.len() {
        return None;
    }
    let mut result = vec![0; usize::try_from(length).ok()?];
    read_at(f, offset, &mut result)?;
    Some(result)
}
fn dimensions(width: u32, height: u32) -> Option<()> {
    (width > 0 && height > 0 && width <= MAX_SOURCE_SIDE && height <= MAX_SOURCE_SIDE).then_some(())
}
fn target(width: u32, height: u32, edge: u32) -> Option<(u32, u32)> {
    dimensions(width, height)?;
    let factor = if edge == 0 {
        1.
    } else {
        (f64::from(edge.min(16384)) / f64::from(width.max(height))).min(1.)
    };
    let w = (f64::from(width) * factor).round().max(1.) as u32;
    let h = (f64::from(height) * factor).round().max(1.) as u32;
    (u64::from(w) * u64::from(h) <= MAX_OUTPUT_PIXELS).then_some((w, h))
}
fn pick_level(width: u32, height: u32, levels: u32, edge: u32) -> u32 {
    if edge == 0 {
        return 0;
    }
    let mut level = 0;
    while level + 1 < levels && (width.max(height) >> (level + 1)).max(1) >= edge {
        level += 1;
    }
    level
}

/// edge = 0 requests the original first mip, subject to a 32 Mi-pixel limit.
/// A preview chooses an existing mip near the requested size before sampling.
pub(crate) fn decode(path: &Path, edge: u32) -> Option<RgbaImage> {
    // Keep malformed bitstreams from unwinding through the platform FFI.
    std::panic::catch_unwind(|| {
        let mut file = File::open(path).ok()?;
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        let surface = match ext.as_str() {
            "ktx" => headers::ktx(&mut file, edge),
            "ktx2" => headers::ktx2(&mut file, edge),
            "pvr" => headers::pvr(&mut file, edge),
            "astc" => headers::astc(&mut file),
            _ => None,
        }?;
        render(&mut file, surface, edge)
    })
    .ok()
    .flatten()
}

fn inflate(file: &mut File, surface: &Surface) -> Option<Vec<u8>> {
    if surface.unpacked == 0 || surface.unpacked > MAX_PAYLOAD {
        return None;
    }
    let encoded = bytes_at(file, surface.offset, surface.length)?;
    let decoder: Box<dyn Read> = match surface.compression {
        2 => {
            // Validate the Zstandard header before its decoder allocates a
            // history window. Only one bounded frame is accepted.
            if !zstd_window_ok(&encoded, MAX_PAYLOAD) {
                return None;
            }
            Box::new(ruzstd::decoding::StreamingDecoder::new(encoded.as_slice()).ok()?)
        }
        3 => Box::new(flate2::read::ZlibDecoder::new(encoded.as_slice())),
        _ => return None,
    };
    let mut output = Vec::new();
    decoder
        .take(surface.unpacked + 1)
        .read_to_end(&mut output)
        .ok()?;
    (output.len() as u64 == surface.unpacked).then_some(output)
}

fn zstd_window_ok(data: &[u8], limit: u64) -> bool {
    let check = || -> Option<bool> {
        if data.get(..4)? != [0x28, 0xb5, 0x2f, 0xfd] {
            return None;
        }
        let flags = *data.get(4)?;
        if flags & 0x18 != 0 {
            return None;
        }
        let single = flags & 0x20 != 0;
        let mut pos = 5;
        if !single {
            let d = *data.get(pos)?;
            let base = 1u64.checked_shl(10 + u32::from(d >> 3))?;
            if base.checked_add(base / 8 * u64::from(d & 7))? > limit {
                return Some(false);
            }
            pos += 1;
        }
        let dict_bytes = [0, 1, 2, 4][usize::from(flags & 3)];
        pos += dict_bytes;
        let size_bytes = match flags >> 6 {
            0 if single => 1,
            0 => 0,
            1 => 2,
            2 => 4,
            _ => 8,
        };
        let mut size = [0; 8];
        size[..size_bytes].copy_from_slice(data.get(pos..pos + size_bytes)?);
        let size = u64::from_le_bytes(size) + if size_bytes == 2 { 256 } else { 0 };
        Some((size_bytes == 0 || size <= limit) && (!single || size > 0))
    };
    check().unwrap_or(false)
}

fn render(file: &mut File, surface: Surface, edge: u32) -> Option<RgbaImage> {
    let (ow, oh) = target(surface.width, surface.height, edge)?;
    let needed = surface.needed()?;
    if surface.offset.checked_add(surface.length)? > file.metadata().ok()?.len()
        || needed > surface.unpacked
    {
        return None;
    }
    let data = if surface.compression != 0 {
        Some(inflate(file, &surface)?)
    } else {
        None
    };
    if let Format::Pvrtc { two, opaque } = surface.format {
        let w = surface.width.max(if two { 16 } else { 8 }) as usize;
        let h = surface.height.max(8) as usize;
        // PVRTC interpolation uses neighboring blocks and is decoded as a mip.
        if w.checked_mul(h)? > 4 * 1024 * 1024 || !w.is_power_of_two() || !h.is_power_of_two() {
            return None;
        }
        let payload = if let Some(data) = data {
            data
        } else {
            bytes_at(file, surface.offset, needed)?
        };
        let mut packed = vec![0; w * h];
        texture2ddecoder::decode_pvrtc(&payload, w, h, &mut packed, two).ok()?;
        let mut img = RgbaImage::new(ow, oh);
        for (x, y, p) in img.enumerate_pixels_mut() {
            let (sx, sy) = source_pixel(&surface, x, y, ow, oh);
            let n = packed[sy as usize * w + sx as usize];
            *p = convert(n, opaque, surface.swizzle);
        }
        return Some(img);
    }
    let row_bytes = surface.row_bytes()?;
    if row_bytes > 16 * 1024 * 1024 {
        return None;
    }
    let (bw, bh, block_bytes) = surface.format.block();
    let mut row = vec![0; row_bytes];
    let mut previous_row = usize::MAX;
    let mut previous_block = usize::MAX;
    let mut block = [0u32; 144];
    let mut img = RgbaImage::new(ow, oh);
    for (x, y, p) in img.enumerate_pixels_mut() {
        let (sx, sy) = source_pixel(&surface, x, y, ow, oh);
        let (sx, sy) = (sx as usize, sy as usize);
        let by = sy / bh;
        if previous_row != by {
            let pos = by.checked_mul(row_bytes)?;
            if let Some(data) = &data {
                row.copy_from_slice(data.get(pos..pos + row_bytes)?);
            } else {
                read_at(file, surface.offset.checked_add(pos as u64)?, &mut row)?;
            }
            previous_row = by;
            previous_block = usize::MAX;
        }
        let bx = sx / bw;
        if previous_block != bx {
            let pos = bx.checked_mul(block_bytes)?;
            surface
                .format
                .decode(row.get(pos..pos + block_bytes)?, &mut block)?;
            previous_block = bx;
        }
        *p = convert(block[(sy % bh) * bw + sx % bw], false, surface.swizzle);
    }
    Some(img)
}
fn source_pixel(surface: &Surface, x: u32, y: u32, w: u32, h: u32) -> (u32, u32) {
    let mut sx = (u64::from(x) * u64::from(surface.width) / u64::from(w)) as u32;
    let mut sy = (u64::from(y) * u64::from(surface.height) / u64::from(h)) as u32;
    if surface.flip_x {
        sx = surface.width - 1 - sx;
    }
    if surface.flip_y {
        sy = surface.height - 1 - sy;
    }
    (sx, sy)
}
fn convert(p: u32, opaque: bool, swizzle: [u8; 4]) -> Rgba<u8> {
    let v = p.to_le_bytes();
    Rgba(swizzle.map(|ch| match ch {
        b'r' => v[2],
        b'g' => v[1],
        b'b' => v[0],
        b'a' => {
            if opaque {
                255
            } else {
                v[3]
            }
        }
        b'1' => 255,
        _ => 0,
    }))
}

#[cfg(test)]
#[path = "textures/tests.rs"]
mod tests;
