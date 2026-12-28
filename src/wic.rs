//! Windows Imaging Component. No COM pointers or open files leave the worker
//! thread. Source stores only the file identity, dimensions and plain pixels.
use image::RgbaImage;
use std::{
    ffi::c_void,
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, TryLockError,
    },
    time::{Duration, SystemTime},
};
use windows_sys::core::{IUnknown_Vtbl, GUID};

const TILE_THRESHOLD: u64 = 16_000_000;
const BAND_WIDTH: u32 = 2048;
const BAND_HEIGHT: u32 = 512;

// PNG and JPEG may decode all scanlines preceding the requested rectangle.
// Share that work across adjacent 512px tiles, without holding a decoder or
// an open file on an arbitrary worker. Two lazy bands cost at most 8 MiB.
struct Band {
    origin: (u32, u32),
    pixels: RgbaImage,
}

pub struct Source {
    path: PathBuf,
    size: (u32, u32),
    stamp: (u64, Option<SystemTime>),
    bands: [Mutex<Option<Band>>; 2],
}

fn stamp(path: &Path) -> Result<(u64, Option<SystemTime>), String> {
    let metadata = path.metadata().map_err(|e| e.to_string())?;
    Ok((metadata.len(), metadata.modified().ok()))
}

fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("已取消".into())
    } else {
        Ok(())
    }
}

impl Source {
    pub fn dimensions(&self) -> (u32, u32) {
        self.size
    }

    pub fn region(&self, rect: [u32; 4], cancel: &AtomicBool) -> Result<RgbaImage, String> {
        check(cancel)?;
        let [x, y, w, h] = rect;
        let (width, height) = self.size;
        if w == 0
            || h == 0
            || x >= width
            || y >= height
            || w > width - x
            || h > height - y
            || u64::from(w) * u64::from(h) > TILE_THRESHOLD
        {
            return Err("请求的图块范围无效".into());
        }
        if stamp(&self.path)? != self.stamp {
            return Err("原图已改变，请重新载入".into());
        }
        // Arbitrary crops and very small sources use an exact WIC rectangle.
        let left = x / BAND_WIDTH * BAND_WIDTH;
        let top = y / BAND_HEIGHT * BAND_HEIGHT;
        let bw = (width - left).min(BAND_WIDTH);
        let bh = (height - top).min(BAND_HEIGHT);
        if x - left + w > bw
            || y - top + h > bh
            || (width, height) == (bw, bh)
            || w < 128
            || h < 128
        {
            return self.read(rect, cancel);
        }
        let index = ((x / BAND_WIDTH) ^ (y / BAND_HEIGHT)) as usize % self.bands.len();
        let mut band = loop {
            check(cancel)?;
            match self.bands[index].try_lock() {
                Ok(lock) => break lock,
                Err(TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(2)),
            }
        };
        if band.as_ref().is_none_or(|v| v.origin != (left, top)) {
            // Drop the previous storage before decoding its replacement.
            *band = None;
            let pixels = self.read([left, top, bw, bh], cancel)?;
            *band = Some(Band {
                origin: (left, top),
                pixels,
            });
        }
        check(cancel)?;
        let pixels = &band.as_ref().ok_or("图块缓存不可用")?.pixels;
        let result = image::imageops::crop_imm(pixels, x - left, y - top, w, h).to_image();
        check(cancel)?;
        Ok(result)
    }

    fn read(&self, rect: [u32; 4], cancel: &AtomicBool) -> Result<RgbaImage, String> {
        check(cancel)?;
        let decoder = Decoder::open(&self.path)?.ok_or("原图已改变或无法读取")?;
        if self.size != decoder.size {
            return Err("原图尺寸已改变".into());
        }
        check(cancel)?;
        rgba(&decoder.frame, rect, cancel)
    }
}

pub fn open(
    path: &Path,
    max_side: usize,
    cancel: &AtomicBool,
) -> Result<Option<(Source, RgbaImage)>, String> {
    check(cancel)?;
    let Some(decoder) = Decoder::open(path)? else {
        return Ok(None);
    };
    check(cancel)?;
    let (w, h) = decoder.size;
    if w.max(h) as usize <= max_side && u64::from(w) * u64::from(h) < TILE_THRESHOLD {
        return Ok(None);
    }
    let small = decoder.overview(max_side.clamp(1, 1536) as u32, cancel)?;
    Ok(Some((
        Source {
            path: path.to_owned(),
            size: decoder.size,
            stamp: stamp(path)?,
            bands: std::array::from_fn(|_| Mutex::new(None)),
        },
        small,
    )))
}

pub(crate) fn image(path: &Path, cancel: &AtomicBool) -> Result<Option<RgbaImage>, String> {
    check(cancel)?;
    let Some(decoder) = Decoder::open(path)? else {
        return Ok(None);
    };
    let (w, h) = decoder.size;
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 67_108_864 {
        return Err("图像过大，无法整图解码".into());
    }
    rgba(&decoder.frame, [0, 0, w, h], cancel).map(Some)
}

pub fn thumbnail(
    path: &Path,
    max_side: usize,
    cancel: &AtomicBool,
) -> Result<Option<RgbaImage>, String> {
    check(cancel)?;
    let Some(decoder) = Decoder::open(path)? else {
        return Ok(None);
    };
    Ok(Some(
        decoder.overview(max_side.clamp(1, 4096) as u32, cancel)?,
    ))
}

pub fn preview(path: &Path, max_side: usize, cancel: &AtomicBool) -> Option<RgbaImage> {
    check(cancel).ok()?;
    let decoder = Decoder::open(path).ok()??;
    let (w, h) = decoder.size;
    if u64::from(w) * u64::from(h) < 4_000_000 {
        return None;
    }
    decoder
        .overview(max_side.clamp(1, 1024) as u32, cancel)
        .ok()
}

fn scaled((w, h): (u32, u32), limit: u32) -> (u32, u32) {
    let long = u64::from(w.max(h));
    let side =
        |n: u32| ((u64::from(n) * u64::from(limit).min(long) + long / 2) / long).max(1) as u32;
    (side(w), side(h))
}

// COM ABI from wincodec.h. Only the used prefixes are declared. Unused
// entries occupy pointer-sized slots, including the inherited IUnknown.
type Raw = *mut c_void;
type Out = *mut Raw;
type Status = i32;
#[repr(C)]
struct Factory {
    unknown: IUnknown_Vtbl,
    from_filename: unsafe extern "system" fn(Raw, *const u16, *const GUID, u32, i32, Out) -> Status,
    unused: [usize; 7],
    create_scaler: unsafe extern "system" fn(Raw, Out) -> Status,
}
#[repr(C)]
struct BitmapDecoder {
    unknown: IUnknown_Vtbl,
    unused: [usize; 10],
    get_frame: unsafe extern "system" fn(Raw, u32, Out) -> Status,
}
#[repr(C)]
struct Bitmap {
    unknown: IUnknown_Vtbl,
    get_size: unsafe extern "system" fn(Raw, *mut u32, *mut u32) -> Status,
    unused: [usize; 3],
    copy: unsafe extern "system" fn(Raw, *const i32, u32, u32, *mut u8) -> Status,
}
#[repr(C)]
struct Scaler {
    bitmap: Bitmap,
    initialize: unsafe extern "system" fn(Raw, Raw, u32, u32, i32) -> Status,
}
const FACTORY: GUID = GUID::from_u128(0xcacaf262_9370_4615_a13b_9f5539da4c0a);
const IID_FACTORY: GUID = GUID::from_u128(0xec5ec8a9_c395_4314_9c77_54d7a935ff70);
const RGBA: GUID = GUID::from_u128(0xf5c7ad2d_6a8d_43dd_a7a8_a29935261ae9);
#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: Raw, mode: u32) -> Status;
    fn CoUninitialize();
    fn CoCreateInstance(
        class: *const GUID,
        outer: Raw,
        context: u32,
        iid: *const GUID,
        result: Out,
    ) -> Status;
}
#[link(name = "windowscodecs")]
extern "system" {
    fn WICConvertBitmapSource(format: *const GUID, source: Raw, result: Out) -> Status;
}
fn status(hr: Status) -> Result<(), String> {
    if hr < 0 {
        Err(format!("Windows 图像解码失败 (0x{hr:08X})"))
    } else {
        Ok(())
    }
}

struct Apartment(bool);
impl Apartment {
    fn enter() -> Result<Self, String> {
        // SAFETY: null reserved argument, COINIT_MULTITHREADED on this worker.
        let hr = unsafe { CoInitializeEx(null_mut(), 0) };
        if hr as u32 == 0x80010106 {
            return Ok(Self(false));
        } // Already in STA.
        status(hr)?;
        Ok(Self(true))
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Both S_OK and S_FALSE require exactly one matching call.
        if self.0 {
            unsafe { CoUninitialize() }
        }
    }
}
struct Interface<T>(*mut *const T);
impl<T> Interface<T> {
    // SAFETY: the creator must return a reference to the requested interface.
    unsafe fn create(create: impl FnOnce(Out) -> Status) -> Result<Self, String> {
        let mut raw = null_mut();
        status(create(&mut raw))?;
        if raw.is_null() {
            return Err("Windows 图像解码器不可用".into());
        }
        Ok(Self(raw.cast()))
    }
    fn raw(&self) -> Raw {
        self.0.cast()
    }
    fn methods(&self) -> &T {
        // SAFETY: non-null, live COM pointer of the indicated interface.
        unsafe { &**self.0 }
    }
}
impl<T> Drop for Interface<T> {
    fn drop(&mut self) {
        // SAFETY: every interface starts with the IUnknown vtable.
        unsafe {
            let base = (*self.0).cast::<IUnknown_Vtbl>();
            ((*base).Release)(self.raw());
        }
    }
}
struct Decoder {
    frame: Interface<Bitmap>,
    _decoder: Interface<BitmapDecoder>,
    factory: Interface<Factory>,
    size: (u32, u32),
    // Fields drop in declaration order; COM must outlive the interfaces.
    _apartment: Apartment,
}
impl Decoder {
    fn open(path: &Path) -> Result<Option<Self>, String> {
        let mut name: Vec<u16> = path.as_os_str().encode_wide().collect();
        if name.contains(&0) {
            return Ok(None);
        }
        name.push(0);
        let apartment = Apartment::enter()?;
        // SAFETY: all out pointers own one reference. The frame inherits
        // IWICBitmapSource. The filename is NUL terminated and valid here.
        unsafe {
            let factory = Interface::<Factory>::create(|out| {
                CoCreateInstance(&FACTORY, null_mut(), 1, &IID_FACTORY, out)
            })?;
            let Ok(decoder) = Interface::<BitmapDecoder>::create(|out| {
                (factory.methods().from_filename)(
                    factory.raw(),
                    name.as_ptr(),
                    null(),
                    0x80000000,
                    0,
                    out,
                )
            }) else {
                return Ok(None);
            };
            let frame = Interface::<Bitmap>::create(|out| {
                (decoder.methods().get_frame)(decoder.raw(), 0, out)
            })?;
            let (mut w, mut h) = (0, 0);
            status((frame.methods().get_size)(frame.raw(), &mut w, &mut h))?;
            if w == 0 || h == 0 || w.max(h) > i32::MAX as u32 {
                return Err("图片尺寸无效".into());
            }
            Ok(Some(Self {
                frame,
                _decoder: decoder,
                factory,
                size: (w, h),
                _apartment: apartment,
            }))
        }
    }
    fn overview(&self, limit: u32, cancel: &AtomicBool) -> Result<RgbaImage, String> {
        check(cancel)?;
        let (w, h) = scaled(self.size, limit);
        let rect = [0, 0, w, h];
        if (w, h) == self.size {
            return rgba(&self.frame, rect, cancel);
        }
        // SAFETY: scaler consumes a live IWICBitmapSource and returns a
        // bitmap source too. Request scaling before conversion to RGBA.
        unsafe {
            let scaler = Interface::<Scaler>::create(|out| {
                (self.factory.methods().create_scaler)(self.factory.raw(), out)
            })?;
            status((scaler.methods().initialize)(
                scaler.raw(),
                self.frame.raw(),
                w,
                h,
                1,
            ))?;
            rgba(&scaler, rect, cancel)
        }
    }
}

fn rgba<T>(
    bitmap: &Interface<T>,
    [x, y, w, h]: [u32; 4],
    cancel: &AtomicBool,
) -> Result<RgbaImage, String> {
    check(cancel)?;
    // SAFETY: called with IWICBitmapSource-derived frame or scaler.
    let source = unsafe {
        Interface::<Bitmap>::create(|out| WICConvertBitmapSource(&RGBA, bitmap.raw(), out))?
    };
    let stride = w.checked_mul(4).ok_or("图块宽度溢出")?;
    let len = stride.checked_mul(h).ok_or("图块尺寸溢出")?;
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(len as usize)
        .map_err(|_| "图块内存不足")?;
    pixels.resize(len as usize, 0);
    let mut row = 0;
    while row < h {
        check(cancel)?;
        let rows = (h - row).min(128);
        let area = [x as i32, (y + row) as i32, w as i32, rows as i32];
        let buffer = &mut pixels[(stride * row) as usize..(stride * (row + rows)) as usize];
        // SAFETY: area matches WICRect, four bytes per pixel and an exact
        // in-bounds slice for the requested rows.
        unsafe {
            status((source.methods().copy)(
                source.raw(),
                area.as_ptr(),
                stride,
                buffer.len() as u32,
                buffer.as_mut_ptr(),
            ))?;
        }
        row += rows;
    }
    check(cancel)?;
    RgbaImage::from_raw(w, h, pixels).ok_or_else(|| "图块尺寸不匹配".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new(suffix: &str) -> Self {
            Self(
                std::env::temp_dir()
                    .join(format!("ImageI-WIC-图像-{}-{suffix}", std::process::id())),
            )
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn dimensions_and_fallback() {
        fn shareable<T: Send + Sync>() {}
        shareable::<Source>();
        assert_eq!(scaled((11200, 5600), 1536), (1536, 768));
        assert_eq!(scaled((1, 999999), 1024), (1, 1024));
        assert_eq!(scaled((53, 21), 1024), (53, 21));
        let file = Fixture::new("unknown.bin");
        std::fs::write(&file.0, b"unsupported image").unwrap();
        assert!(open(&file.0, 4096, &AtomicBool::new(false))
            .unwrap()
            .is_none());
        assert!(open(&file.0, 4096, &AtomicBool::new(true)).is_err());
    }

    #[test]
    fn png_region_matches_source_across_workers() {
        let file = Fixture::new("alpha.png");
        let pixels = RgbaImage::from_fn(2211, 541, |x, y| {
            Rgba([x as u8, y as u8, 128, (x % 160 + 80) as u8])
        });
        pixels.save(&file.0).unwrap();
        let cancel = AtomicBool::new(false);
        assert!(open(&file.0, 4096, &cancel).unwrap().is_none());
        assert!(preview(&file.0, 4096, &cancel).is_none());
        let (source, small) = open(&file.0, 512, &cancel).unwrap().unwrap();
        assert_eq!(source.dimensions(), pixels.dimensions());
        assert_eq!(small.dimensions(), scaled(pixels.dimensions(), 512));
        std::thread::scope(|scope| {
            for rect in [
                [0, 0, 512, 512],
                [512, 0, 512, 512],
                [2030, 70, 171, 412],
                [2210, 540, 1, 1],
            ] {
                let source = &source;
                let pixels = &pixels;
                let cancel = &cancel;
                scope.spawn(move || {
                    let [x, y, w, h] = rect;
                    let actual = source.region(rect, cancel).unwrap();
                    assert_eq!(
                        actual,
                        image::imageops::crop_imm(pixels, x, y, w, h).to_image()
                    );
                });
            }
        });
        assert!(source.region([u32::MAX, 0, 1, 1], &cancel).is_err());
        assert!(source.region([2210, 540, 2, 1], &cancel).is_err());
        assert!(source.region([1, 1, 0, 1], &cancel).is_err());
        assert!(source
            .region([0, 0, 512, 512], &AtomicBool::new(true))
            .is_err());
        std::fs::write(&file.0, b"changed").unwrap();
        assert!(source.region([0, 0, 512, 512], &cancel).is_err());
    }

    #[test]
    fn jpeg_and_progressive_preview() {
        let file = Fixture::new("opaque.jpg");
        let pixels = RgbImage::from_pixel(260, 150, Rgb([234, 45, 14]));
        pixels.save(&file.0).unwrap();
        let cancel = AtomicBool::new(false);
        assert_eq!(
            thumbnail(&file.0, 128, &cancel)
                .unwrap()
                .unwrap()
                .dimensions(),
            (128, 74)
        );
        let (source, small) = open(&file.0, 130, &cancel).unwrap().unwrap();
        assert_eq!(small.dimensions(), (130, 75));
        assert_eq!(
            source
                .region([30, 20, 11, 12], &cancel)
                .unwrap()
                .get_pixel(0, 0)[3],
            255
        );
        let gray = Fixture::new("progressive.png");
        image::GrayImage::new(2500, 1600).save(&gray.0).unwrap();
        assert_eq!(
            preview(&gray.0, 8192, &cancel).unwrap().dimensions(),
            (1024, 655)
        );
        assert!(preview(&gray.0, 8192, &AtomicBool::new(true)).is_none());
    }
}
