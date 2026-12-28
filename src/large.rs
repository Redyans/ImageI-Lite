//! Large images keep only a reduced overview resident. Every request opens its
//! own file/decoder so independent tiles can be requested concurrently.
use image::{Rgba, RgbaImage};
use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tiff::{
    decoder::{ChunkType, Decoder, DecodingResult},
    tags::{ByteOrder, Tag},
    ColorType,
};

const MIN_PIXELS: u64 = 16_000_000;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("已取消".into())
    } else {
        Ok(())
    }
}

pub struct Source(Kind);
enum Kind {
    Raster(PathBuf, (u32, u32)),
    Asset(crate::asset::Asset),
    Wic(crate::wic::Source),
    Diff(crate::compare::Difference),
}

impl Source {
    pub fn difference(diff: crate::compare::Difference) -> Self {
        Self(Kind::Diff(diff))
    }
    pub fn dimensions(&self) -> (u32, u32) {
        match &self.0 {
            Kind::Raster(_, size) => *size,
            Kind::Asset(s) => s.dimensions(),
            Kind::Wic(s) => s.dimensions(),
            Kind::Diff(d) => d.dimensions(),
        }
    }
    pub fn region(&self, rect: [u32; 4], cancel: &AtomicBool) -> Result<RgbaImage, String> {
        check(cancel)?;
        let (width, height) = self.dimensions();
        let [x, y, w, h] = rect;
        if w == 0
            || h == 0
            || x >= width
            || y >= height
            || w > width - x
            || h > height - y
            || u64::from(w) * u64::from(h) > 16_000_000
        {
            return Err("请求的图块范围无效".into());
        }
        match &self.0 {
            Kind::Raster(path, size) => {
                let mut raster = Raster::probe(path)?.ok_or("原图已改变")?;
                if raster.size != *size {
                    return Err("原图尺寸已改变".into());
                }
                raster.read(rect, (w, h), cancel)
            }
            Kind::Asset(s) => s.region(rect, cancel),
            Kind::Wic(s) => s.region(rect, cancel),
            Kind::Diff(d) => d.region(rect, cancel),
        }
    }
}

pub fn open(
    path: &Path,
    max_side: usize,
    cancel: &AtomicBool,
) -> Result<Option<(Arc<Source>, RgbaImage)>, String> {
    check(cancel)?;
    let limit = max_side.clamp(1, 1536);
    if let Some(asset) = crate::asset::probe(path, MIN_PIXELS, max_side)? {
        let small = asset.overview(limit, cancel)?;
        return Ok(Some((Arc::new(Source(Kind::Asset(asset))), small)));
    }
    if let Some(mut raster) = Raster::probe(path)? {
        let (w, h) = raster.size;
        if w.max(h) as usize <= max_side && u64::from(w) * u64::from(h) < MIN_PIXELS {
            return Ok(None);
        }
        let small = raster.overview(limit, cancel)?;
        return Ok(Some((
            Arc::new(Source(Kind::Raster(path.to_owned(), raster.size))),
            small,
        )));
    }
    Ok(crate::wic::open(path, max_side, cancel)?
        .map(|(s, img)| (Arc::new(Source(Kind::Wic(s))), img)))
}

pub fn thumbnail(
    path: &Path,
    max_side: usize,
    cancel: &AtomicBool,
) -> Result<Option<RgbaImage>, String> {
    check(cancel)?;
    let limit = max_side.clamp(1, 4096);
    if let Some(asset) = crate::asset::probe(path, 0, limit)? {
        return Ok(Some(asset.overview(limit, cancel)?));
    }
    if let Some(mut raster) = Raster::probe(path)? {
        return Ok(Some(raster.overview(limit, cancel)?));
    }
    crate::wic::thumbnail(path, limit, cancel)
}

pub fn preview(path: &Path, max_side: usize, cancel: &AtomicBool) -> Option<RgbaImage> {
    let limit = max_side.clamp(1, 1024);
    if let Some(asset) = crate::asset::probe(path, 4_000_000, max_side)
        .ok()
        .flatten()
    {
        return asset.overview(limit, cancel).ok();
    }
    if let Some(mut raster) = Raster::probe(path).ok().flatten() {
        let (w, h) = raster.size;
        return if u64::from(w) * u64::from(h) >= 4_000_000 {
            raster.overview(limit, cancel).ok()
        } else {
            None
        };
    }
    crate::wic::preview(path, max_side, cancel)
}

struct Raster {
    size: (u32, u32),
    storage: Storage,
}
enum Storage {
    Bmp {
        file: File,
        offset: u64,
        stride: u64,
        top_down: bool,
        bytes: usize,
    },
    Tiff {
        decoder: Box<Decoder<BufReader<File>>>,
        color: ColorType,
    },
}

impl Raster {
    fn probe(path: &Path) -> Result<Option<Self>, String> {
        let ext = path
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        match ext.as_str() {
            "bmp" => Self::bmp(File::open(path).map_err(err)?),
            "tif" | "tiff" => Self::tiff(File::open(path).map_err(err)?),
            _ => Ok(None),
        }
    }
    fn bmp(mut file: File) -> Result<Option<Self>, String> {
        let mut b = [0u8; 54];
        file.read_exact(&mut b).map_err(err)?;
        let number = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let bits = u16::from_le_bytes([b[28], b[29]]);
        if b[..2] != *b"BM"
            || number(14) < 40
            || b[26..28] != [1, 0]
            || number(30) != 0
            || !matches!(bits, 24 | 32)
        {
            return Ok(None);
        }
        let w = number(18);
        let signed_height = number(22) as i32;
        let h = signed_height.unsigned_abs();
        let offset = u64::from(number(10));
        let bytes = usize::from(bits / 8);
        let stride = (u64::from(w) * bytes as u64).next_multiple_of(4);
        let len = file.metadata().map_err(err)?.len();
        if w == 0
            || w > i32::MAX as u32
            || h == 0
            || offset < 14 + u64::from(number(14))
            || u64::from(h) > len.saturating_sub(offset) / stride
        {
            return Err("BMP 文件不完整或尺寸错误".into());
        }
        Ok(Some(Self {
            size: (w, h),
            storage: Storage::Bmp {
                file,
                offset,
                stride,
                top_down: signed_height < 0,
                bytes,
            },
        }))
    }
    fn tiff(file: File) -> Result<Option<Self>, String> {
        let mut decoder = Box::new(Decoder::new(BufReader::new(file)).map_err(err)?);
        let size = decoder.dimensions().map_err(err)?;
        if size.0 == 0 || size.1 == 0 {
            return Err("TIFF 尺寸无效".into());
        }
        let color = decoder.colortype().map_err(err)?;
        if !matches!(
            color,
            ColorType::Gray(8 | 16)
                | ColorType::GrayA(8 | 16)
                | ColorType::RGB(8 | 16)
                | ColorType::RGBA(8 | 16)
        ) || decoder
            .find_tag_unsigned::<u16>(Tag::PlanarConfiguration)
            .map_err(err)?
            .unwrap_or(1)
            != 1
            || decoder
                .find_tag_unsigned_vec::<u16>(Tag::SampleFormat)
                .map_err(err)?
                .is_some_and(|samples| samples.iter().any(|&v| v != 1))
        {
            return Ok(None);
        }
        Ok(Some(Self {
            size,
            storage: Storage::Tiff { decoder, color },
        }))
    }
    fn overview(&mut self, limit: usize, cancel: &AtomicBool) -> Result<RgbaImage, String> {
        let (w, h) = self.size;
        let factor = (limit as f64 / f64::from(w.max(h))).min(1.);
        let out = (
            (w as f64 * factor).round().max(1.) as u32,
            (h as f64 * factor).round().max(1.) as u32,
        );
        self.read([0, 0, w, h], out, cancel)
    }
    fn read(
        &mut self,
        [x, y, w, h]: [u32; 4],
        (ow, oh): (u32, u32),
        cancel: &AtomicBool,
    ) -> Result<RgbaImage, String> {
        let xs = samples(x, w, ow);
        let ys = samples(y, h, oh);
        let mut out = RgbaImage::new(ow, oh);
        match &mut self.storage {
            Storage::Bmp {
                file,
                offset,
                stride,
                top_down,
                bytes,
            } => {
                let mut buf = Vec::new();
                for (j, &sy) in ys.iter().enumerate() {
                    check(cancel)?;
                    let row = if *top_down { sy } else { self.size.1 - 1 - sy };
                    let start = *offset + u64::from(row) * *stride;
                    read_row(file, start, &xs, *bytes, &mut buf, |i, p| {
                        out.put_pixel(i as u32, j as u32, Rgba([p[2], p[1], p[0], 255]));
                    })?;
                }
            }
            Storage::Tiff { decoder, color } => {
                read_tiff(decoder, *color, &xs, &ys, &mut out, cancel)?
            }
        }
        Ok(out)
    }
}

fn samples(origin: u32, len: u32, n: u32) -> Vec<u32> {
    (0..n)
        .map(|i| origin + ((2 * i as u64 + 1) * u64::from(len) / (2 * n as u64)) as u32)
        .collect()
}

// A sparse overview of an exceptionally wide raster must not buffer an entire row.
fn read_row<R: Read + Seek>(
    f: &mut R,
    start: u64,
    xs: &[u32],
    bytes: usize,
    buf: &mut Vec<u8>,
    mut put: impl FnMut(usize, &[u8]),
) -> Result<(), String> {
    let mut i = 0;
    while i < xs.len() {
        let x = xs[i];
        let count = xs[i..].partition_point(|p| ((*p - x) as usize) < (1 << 20) / bytes);
        let end = i + count;
        let n = (xs[end - 1] - x + 1) as usize * bytes;
        buf.resize(n, 0);
        f.seek(SeekFrom::Start(start + u64::from(x) * bytes as u64))
            .map_err(err)?;
        f.read_exact(buf).map_err(err)?;
        for (k, &sx) in xs[i..end].iter().enumerate() {
            let p = (sx - x) as usize * bytes;
            put(i + k, &buf[p..p + bytes]);
        }
        i = end;
    }
    Ok(())
}

fn pixel(p: &[u8], channels: usize, step: usize, big: bool, invert: bool) -> Rgba<u8> {
    let sample = |i: usize| {
        if step == 1 {
            p[i]
        } else {
            let a = [p[i * 2], p[i * 2 + 1]];
            let value = if big {
                u16::from_be_bytes(a)
            } else {
                u16::from_le_bytes(a)
            };
            ((u32::from(value) + 128) / 257) as u8
        }
    };
    let gray = if invert { 255 - sample(0) } else { sample(0) };
    Rgba(match channels {
        1 => [gray, gray, gray, 255],
        2 => [gray, gray, gray, sample(1)],
        3 => [sample(0), sample(1), sample(2), 255],
        _ => [sample(0), sample(1), sample(2), sample(3)],
    })
}

fn read_tiff(
    d: &mut Decoder<BufReader<File>>,
    color: ColorType,
    xs: &[u32],
    ys: &[u32],
    out: &mut RgbaImage,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let (cw, ch) = d.chunk_dimensions();
    if cw == 0 || ch == 0 {
        return Err("TIFF 分块尺寸无效".into());
    }
    let (width, _) = d.dimensions().map_err(err)?;
    let stride = width.div_ceil(cw);
    let channels = usize::from(color.num_samples());
    let step = usize::from(color.bit_depth() / 8);
    let bytes = step * channels;
    let direct = d
        .find_tag_unsigned::<u16>(Tag::Compression)
        .map_err(err)?
        .unwrap_or(1)
        == 1
        && d.find_tag_unsigned::<u16>(Tag::Predictor)
            .map_err(err)?
            .unwrap_or(1)
            == 1;
    let big = d.byte_order() == ByteOrder::BigEndian;
    let invert = d
        .find_tag_unsigned::<u16>(Tag::PhotometricInterpretation)
        .map_err(err)?
        == Some(0);
    let (offsets, lengths) = if direct {
        let (offset, length) = if matches!(d.get_chunk_type(), ChunkType::Strip) {
            (Tag::StripOffsets, Tag::StripByteCounts)
        } else {
            (Tag::TileOffsets, Tag::TileByteCounts)
        };
        (
            d.get_tag_u64_vec(offset).map_err(err)?,
            d.get_tag_u64_vec(length).map_err(err)?,
        )
    } else {
        (vec![], vec![])
    };
    let mut buffer = Vec::new();
    let mut top = 0;
    while top < ys.len() {
        let cy = ys[top] / ch;
        let bottom = top + ys[top..].partition_point(|y| *y / ch == cy);
        let mut left = 0;
        while left < xs.len() {
            check(cancel)?;
            let cx = xs[left] / cw;
            let right = left + xs[left..].partition_point(|x| *x / cw == cx);
            let block = cy
                .checked_mul(stride)
                .and_then(|v| v.checked_add(cx))
                .ok_or("TIFF 分块索引越界")?;
            let start_x = cx * cw;
            let start_y = cy * ch;
            if direct {
                // Raw strips can be gigabytes each; seek only to the rows and columns requested.
                let offset = *offsets.get(block as usize).ok_or("TIFF 缺少偏移")?;
                let length = *lengths.get(block as usize).ok_or("TIFF 缺少长度")?;
                let local: Vec<_> = xs[left..right].iter().map(|x| x - start_x).collect();
                for j in top..bottom {
                    check(cancel)?;
                    let row = u64::from(ys[j] - start_y) * u64::from(cw);
                    let end = row + u64::from(xs[right - 1] - start_x) + 1;
                    if end > length / bytes as u64 || offset.checked_add(length).is_none() {
                        return Err("TIFF 分块被截断".into());
                    }
                    read_row(
                        d.inner(),
                        offset + row * bytes as u64,
                        &local,
                        bytes,
                        &mut buffer,
                        |i, p| {
                            out.put_pixel(
                                (left + i) as u32,
                                j as u32,
                                pixel(p, channels, step, big, invert),
                            );
                        },
                    )?;
                }
            } else {
                let (bw, bh) = d.chunk_data_dimensions(block);
                if u64::from(bw) * u64::from(bh) > (128 << 20) / bytes as u64 {
                    return Err("TIFF 单个压缩条带过大，请使用分块存储".into());
                }
                let mut chunk = d.read_chunk(block).map_err(err)?;
                if !matches!(
                    (&chunk, step),
                    (DecodingResult::U8(_), 1) | (DecodingResult::U16(_), 2)
                ) {
                    return Err("TIFF 数据类型不受支持".into());
                }
                let decoded = chunk.as_buffer(0);
                let data = decoded.as_bytes();
                for j in top..bottom {
                    check(cancel)?;
                    for i in left..right {
                        let k = ((ys[j] - start_y) as usize * bw as usize
                            + (xs[i] - start_x) as usize)
                            * bytes;
                        let p = data.get(k..k + bytes).ok_or("TIFF 数据不完整")?;
                        out.put_pixel(
                            i as u32,
                            j as u32,
                            pixel(p, channels, step, cfg!(target_endian = "big"), false),
                        );
                    }
                }
            }
            left = right;
        }
        top = bottom;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, thread};
    use tiff::encoder::{colortype::RGBA16, Compression, TiffEncoder};

    struct Temp(PathBuf);
    impl Temp {
        fn new(ext: &str) -> Self {
            Self(std::env::temp_dir().join(format!(
                "imagei-large-{}-{:?}.{ext}",
                std::process::id(),
                thread::current().id()
            )))
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn padded_bmp_rows_bottom_up_crop_and_cancel() {
        let path = Temp::new("bmp");
        let img = image::RgbImage::from_fn(11, 7, |x, y| image::Rgb([x as u8, y as u8, 93]));
        img.save(&path.0).unwrap();
        let cancel = AtomicBool::new(false);
        let (source, preview) = open(&path.0, 5, &cancel).unwrap().unwrap();
        assert_eq!(preview.dimensions(), (5, 3));
        assert_eq!(source.dimensions(), (11, 7));
        assert_eq!(preview.get_pixel(2, 1).0, [5, 3, 93, 255]);
        let tile = source.region([6, 3, 5, 4], &cancel).unwrap();
        assert_eq!(tile.get_pixel(4, 3).0, [10, 6, 93, 255]);
        assert!(source.region([10, 6, 2, 1], &cancel).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert!(source.region([6, 3, 5, 4], &cancel).is_err());
    }

    #[test]
    fn bigtiff_16bit_cross_strip_region_and_preview() {
        let cancel = AtomicBool::new(false);
        let pixels: Vec<u16> = (0..60)
            .flat_map(|i| [i as u16 * 257, 0, 65535, 32896])
            .collect();
        for compression in [Compression::Uncompressed, Compression::Lzw] {
            let path = Temp::new("tiff");
            {
                let mut encoder = TiffEncoder::new_big(File::create(&path.0).unwrap())
                    .unwrap()
                    .with_compression(compression);
                let mut image = encoder.new_image::<RGBA16>(10, 6).unwrap();
                image.rows_per_strip(2).unwrap();
                image.write_data(&pixels).unwrap();
            }
            let (source, preview) = open(&path.0, 5, &cancel).unwrap().unwrap();
            assert_eq!(preview.dimensions(), (5, 3));
            assert_eq!(preview.get_pixel(2, 1).0, [35, 0, 255, 128]);
            let tile = source.region([2, 1, 7, 5], &cancel).unwrap();
            for (x, y, p) in tile.enumerate_pixels() {
                assert_eq!(p.0, [(x + 2 + 10 * (y + 1)) as u8, 0, 255, 128]);
            }
        }
    }
}
