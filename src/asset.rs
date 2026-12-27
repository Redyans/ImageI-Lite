//! Random access for flattened PSD, DDS base mip and true-colour TGA.
//! These formats keep rows/blocks independently addressable on disk.
use image::{Rgba, RgbaImage};
use image_dds::ImageFormat;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub struct Asset {
    path: PathBuf,
    size: (u32, u32),
    format: Kind,
}
enum Kind {
    Psd {
        offset: u64,
        rows: Vec<u64>,
        channels: u32,
        bytes: u32,
    },
    Tga {
        offset: u64,
        top: bool,
        bytes: u32,
    },
    Dds {
        offset: u64,
        format: ImageFormat,
        pitch: u32,
        block: u32,
    },
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn read_at(f: &mut File, offset: u64, buf: &mut [u8]) -> Result<(), String> {
    f.seek(SeekFrom::Start(offset)).map_err(err)?;
    f.read_exact(buf).map_err(err)
}
fn cancelled(flag: &AtomicBool) -> Result<(), String> {
    if flag.load(Ordering::Relaxed) {
        Err("已取消".into())
    } else {
        Ok(())
    }
}

pub fn probe(path: &Path, min_pixels: u64, side: usize) -> Result<Option<Asset>, String> {
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "dds" | "psd" | "tga") {
        return Ok(None);
    }
    let mut f = File::open(path).map_err(err)?;
    let len = f.metadata().map_err(err)?.len();
    let need =
        |w: u32, h: u32| w.max(h) as usize > side || u64::from(w) * u64::from(h) >= min_pixels;
    let (size, format) = match ext.as_str() {
        "psd" => {
            let mut hd = [0; 26];
            f.read_exact(&mut hd).map_err(err)?;
            if &hd[0..6] != b"8BPS\0\x01" {
                return Ok(None);
            }
            let h = u32::from_be_bytes(hd[14..18].try_into().unwrap());
            let w = u32::from_be_bytes(hd[18..22].try_into().unwrap());
            if !need(w, h) {
                return Ok(None);
            }
            let channels = u16::from_be_bytes([hd[12], hd[13]]) as u32;
            let depth = u16::from_be_bytes([hd[22], hd[23]]) as u32;
            if !matches!(depth, 8 | 16) || !(3..=56).contains(&channels) || hd[24..26] != [0, 3] {
                return Ok(None);
            }
            if w == 0 || h == 0 || w > 30_000 || h > 30_000 {
                return Err("PSD 尺寸无效".into());
            }
            let mut b = [0; 4];
            for _ in 0..3 {
                f.read_exact(&mut b).map_err(err)?;
                f.seek(SeekFrom::Current(u32::from_be_bytes(b) as i64))
                    .map_err(err)?;
            }
            f.read_exact(&mut b[..2]).map_err(err)?;
            let mode = u16::from_be_bytes([b[0], b[1]]);
            let mut rows = vec![];
            let offset = f.stream_position().map_err(err)?;
            if mode == 1 {
                let count = (channels * h) as usize;
                let mut table = vec![0; count * 2];
                f.read_exact(&mut table).map_err(err)?;
                let mut p = offset + table.len() as u64;
                rows.push(p);
                for r in table.chunks_exact(2) {
                    p += u16::from_be_bytes([r[0], r[1]]) as u64;
                    rows.push(p);
                }
                if p > len {
                    return Err("PSD 行长度超出文件".into());
                }
            } else if mode != 0 {
                return Ok(None);
            }
            (
                (w, h),
                Kind::Psd {
                    offset,
                    rows,
                    channels: channels.min(4),
                    bytes: depth / 8,
                },
            )
        }
        "tga" => {
            let mut b = [0; 18];
            f.read_exact(&mut b).map_err(err)?;
            let w = u16::from_le_bytes([b[12], b[13]]) as u32;
            let h = u16::from_le_bytes([b[14], b[15]]) as u32;
            if !need(w, h)
                || b[1] != 0
                || b[2] != 2
                || b[17] & 0xd0 != 0
                || !matches!(b[16], 24 | 32)
            {
                return Ok(None);
            }
            (
                (w, h),
                Kind::Tga {
                    offset: 18 + b[0] as u64,
                    top: b[17] & 32 != 0,
                    bytes: b[16] as u32 / 8,
                },
            )
        }
        _ => {
            let dds = image_dds::ddsfile::Dds::read(f.take(148)).map_err(err)?;
            let (w, h) = (dds.get_width(), dds.get_height());
            if !need(w, h) {
                return Ok(None);
            }
            if w == 0 || h == 0 || w.max(h) > 131072 {
                return Err("DDS 尺寸无效".into());
            }
            let format = image_dds::dds_image_format(&dds).map_err(|_| "不支持的 DDS 格式")?;
            let pitch = dds.get_pitch().ok_or("DDS 行宽无效")?;
            let block = dds.get_pitch_height();
            let offset = if dds.header10.is_some() { 148 } else { 128 };
            if !matches!(block, 1 | 4)
                || pitch == 0
                || offset + pitch as u64 * h.div_ceil(block) as u64 > len
                || pitch > 16 * w.div_ceil(block)
                || pitch % w.div_ceil(block) != 0
            {
                return Err("DDS 数据不完整或行宽无效".into());
            }
            (
                (w, h),
                Kind::Dds {
                    offset,
                    format,
                    pitch,
                    block,
                },
            )
        }
    };
    if size.0 == 0 || size.1 == 0 {
        return Err("图片尺寸无效".into());
    }
    Ok(Some(Asset {
        path: path.to_owned(),
        size,
        format,
    }))
}

fn unpack(packed: &[u8], out: &mut [u8]) -> Result<(), String> {
    let (mut i, mut o) = (0, 0);
    while o < out.len() {
        let n = *packed.get(i).ok_or("PSD 行数据缺失")?;
        i += 1;
        if n == 128 {
            continue;
        }
        let len = if n < 128 {
            n as usize + 1
        } else {
            257 - n as usize
        };
        let dst = out.get_mut(o..o + len).ok_or("PSD 行数据超长")?;
        if n < 128 {
            dst.copy_from_slice(packed.get(i..i + len).ok_or("PSD 行数据不足")?);
            i += len;
        } else {
            dst.fill(*packed.get(i).ok_or("PSD 行数据不足")?);
            i += 1;
        }
        o += len;
    }
    Ok(())
}

impl Asset {
    pub fn dimensions(&self) -> (u32, u32) {
        self.size
    }
    pub fn region(&self, r: [u32; 4], flag: &AtomicBool) -> Result<RgbaImage, String> {
        let mut f = File::open(&self.path).map_err(err)?;
        self.read(&mut f, r, flag)
    }
    pub fn overview(&self, max_side: usize, flag: &AtomicBool) -> Result<RgbaImage, String> {
        let (w, h) = self.size;
        let scale = (max_side as f64 / w.max(h) as f64).min(1.);
        let ow = (w as f64 * scale).round().max(1.) as u32;
        let oh = (h as f64 * scale).round().max(1.) as u32;
        let mut out = RgbaImage::new(ow, oh);
        let mut f = File::open(&self.path).map_err(err)?;
        for j in 0..oh {
            cancelled(flag)?;
            let y = ((j as u64 * 2 + 1) * h as u64 / (2 * oh as u64)) as u32;
            let row = self.read(&mut f, [0, y, w, 1], flag)?;
            for i in 0..ow {
                let x = ((i as u64 * 2 + 1) * w as u64 / (2 * ow as u64)) as u32;
                out.put_pixel(i, j, *row.get_pixel(x, 0));
            }
        }
        Ok(out)
    }
    fn read(
        &self,
        f: &mut File,
        [x, y, w, h]: [u32; 4],
        flag: &AtomicBool,
    ) -> Result<RgbaImage, String> {
        let (width, height) = self.size;
        if w == 0
            || h == 0
            || w > width.saturating_sub(x)
            || h > height.saturating_sub(y)
            || w as u64 * h as u64 > 16_000_000
        {
            return Err("无效区域".into());
        }
        let mut out = RgbaImage::from_pixel(w, h, Rgba([0, 0, 0, 255]));
        match &self.format {
            Kind::Tga { offset, top, bytes } => {
                let mut buf = vec![0; (w * bytes) as usize];
                for j in 0..h {
                    cancelled(flag)?;
                    let row = if *top { y + j } else { height - 1 - y - j };
                    read_at(
                        f,
                        offset + (row as u64 * width as u64 + x as u64) * (*bytes as u64),
                        &mut buf,
                    )?;
                    for (i, p) in buf.chunks_exact(*bytes as usize).enumerate() {
                        out.put_pixel(
                            i as u32,
                            j,
                            Rgba([p[2], p[1], p[0], p.get(3).copied().unwrap_or(255)]),
                        );
                    }
                }
            }
            Kind::Psd {
                offset,
                rows,
                channels,
                bytes,
            } => {
                let mut buf = vec![0; (width * bytes) as usize];
                let mut packed = Vec::new();
                for channel in 0..*channels {
                    for j in 0..h {
                        cancelled(flag)?;
                        let row = (channel * height + y + j) as usize;
                        if rows.is_empty() {
                            let start =
                                offset + (row as u64 * width as u64 + x as u64) * (*bytes as u64);
                            read_at(f, start, &mut buf[..(w * bytes) as usize])?;
                        } else {
                            packed.resize((rows[row + 1] - rows[row]) as usize, 0);
                            read_at(f, rows[row], &mut packed)?;
                            unpack(&packed, &mut buf)?;
                        }
                        let start = if rows.is_empty() { 0 } else { x };
                        for i in 0..w {
                            out.get_pixel_mut(i, j)[channel as usize] =
                                buf[((start + i) * bytes) as usize];
                        }
                    }
                }
            }
            Kind::Dds {
                offset,
                format,
                pitch,
                block,
            } => {
                let block = *block;
                let bx = x / block;
                let by = y / block;
                let bw = (x + w).div_ceil(block) - bx;
                let bh = (y + h).div_ceil(block) - by;
                let bytes = pitch / width.div_ceil(block);
                let mut data = vec![0; (bw * bh * bytes) as usize];
                for j in 0..bh {
                    cancelled(flag)?;
                    let start = offset + (by + j) as u64 * (*pitch as u64) + (bx * bytes) as u64;
                    read_at(
                        f,
                        start,
                        &mut data[(j * bw * bytes) as usize..((j + 1) * bw * bytes) as usize],
                    )?;
                }
                let img = image_dds::Surface {
                    width: bw * block,
                    height: bh * block,
                    depth: 1,
                    layers: 1,
                    mipmaps: 1,
                    image_format: *format,
                    data,
                }
                .decode_rgba8()
                .map_err(err)?
                .into_image()
                .map_err(err)?;
                return Ok(image::imageops::crop_imm(&img, x % block, y % block, w, h).to_image());
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn packbits_handles_repeat_and_literal() {
        let mut row = [0; 6];
        super::unpack(&[128, 254, 4, 2, 1, 2, 3], &mut row).unwrap();
        assert_eq!(row, [4, 4, 4, 1, 2, 3]);
        assert!(super::unpack(&[240, 2], &mut row).is_err());
    }
}
