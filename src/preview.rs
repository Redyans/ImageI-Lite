//! Shared local-only decoder. Explorer and heavy quick previews call the same
//! EXE via a bounded private memory mapping. No eframe, image list or GPU startup.
use image::{ImageDecoder, Rgba, RgbaImage};
use std::{
    ffi::{OsStr, OsString},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::MetadataExt,
    },
    path::{Path, PathBuf, Prefix},
    sync::atomic::AtomicBool,
};
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

pub const GROUPS: &[(&str, &[&str])] = &[
    (
        "设计与贴图",
        &["tga", "dds", "psd", "psb", "hdr", "exr", "ai", "svg", "eps"],
    ),
    (
        "三维工程",
        &["max", "ma", "mb", "blend", "fbx", "obj", "glb", "vrm"],
    ),
    ("游戏纹理", &["ktx", "ktx2", "pvr", "astc"]),
    ("相机 RAW", &["cr2", "cr3", "nef", "arw", "dng", "raf"]),
    (
        "办公文档",
        &[
            "pdf", "ppt", "pptx", "pptm", "xls", "xlsx", "xlsm", "doc", "docx", "docm",
        ],
    ),
    (
        "视频",
        &[
            "mp4", "mov", "m4v", "avi", "mkv", "webm", "wmv", "flv", "ts", "m2ts", "mpg", "mpeg",
            "3gp", "vob", "mxf",
        ],
    ),
    (
        "常用图片",
        &[
            "jpg", "jpeg", "png", "webp", "bmp", "gif", "tif", "tiff", "ico", "heic", "heif",
            "avif", "jxl", "jxr", "apng", "qoi",
        ],
    ),
];
const MAX_EDGE: u32 = 2560;
type Frame = (RgbaImage, i32);
extern "C" {
    fn imagei_media(
        path: *const u16,
        kind: i32,
        edge: i32,
        page: i32,
        bytes: *mut u8,
        width: *mut i32,
        height: *mut i32,
        count: *mut i32,
    ) -> i32;
    fn imagei_run_channel(map: usize, request: usize, done: usize, max_edge: u32) -> i32;
    fn imagei_isolated(
        path: *const u16,
        edge: i32,
        page: i32,
        ev: i32,
        rgba: *mut u8,
        width: *mut i32,
        height: *mut i32,
        pages: *mut i32,
    ) -> i32;
    fn quick_run(path: *const u16, flags: i32) -> i32;
    fn quick_archive_list(section: usize) -> i32;
    fn quick_running() -> i32;
    fn quick_stop();
}

pub fn running() -> bool {
    unsafe { quick_running() != 0 }
}
pub fn stop() {
    unsafe { quick_stop() }
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

pub(crate) fn local(path: &Path) -> Option<u64> {
    let std::path::Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return None;
    };
    if !path.is_absolute()
        || path
            .components()
            .skip(1)
            .any(|p| p.as_os_str().encode_wide().any(|c| c == 58))
    {
        return None;
    }
    let root = [drive as u16, 58, 92, 0];
    if !matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 6) {
        return None;
    }
    let meta = path.symlink_metadata().ok()?;
    // Refuse offline/recall placeholders and links, including when a worker
    // is invoked directly from the command line.
    (meta.is_file() && meta.file_attributes() & (0x400 | 0x1000 | 0x40000 | 0x400000) == 0)
        .then_some(meta.len())
}

fn media(path: &Path, kind: i32, edge: u32, page: i32) -> Option<Frame> {
    let name = wide(path.as_os_str());
    let mut buffer = Vec::<u8>::with_capacity(edge as usize * edge as usize * 4);
    let (mut width, mut height, mut pages) = (0, 0, 1);
    // SAFETY: media.cpp writes a tightly packed RGBA rectangle no larger
    // than edge x edge. It never keeps any pointers after the call.
    unsafe {
        if imagei_media(
            name.as_ptr(),
            kind,
            edge as i32,
            page,
            buffer.as_mut_ptr(),
            &mut width,
            &mut height,
            &mut pages,
        ) == 0
            || !(1..=edge as i32).contains(&width)
            || !(1..=edge as i32).contains(&height)
            || pages <= 0
        {
            return None;
        }
        buffer.set_len((width * height * 4) as usize);
    }
    Some((
        RgbaImage::from_raw(width as u32, height as u32, buffer)?,
        pages,
    ))
}

fn tone(value: f32, gain: f32) -> u8 {
    let v = (value * gain).clamp(0., 65536.);
    ((v / (1. + v)).powf(1. / 2.2) * 255. + 0.5) as u8
}
fn fitted(w: usize, h: usize, edge: u32) -> (u32, u32) {
    let s = (edge as f64 / w.max(h) as f64).min(1.);
    let side = |n: usize| (n as f64 * s).round().max(1.) as u32;
    (side(w), side(h))
}

fn floating(path: &Path, edge: u32, ev: i32, exr: bool) -> Option<RgbaImage> {
    let gain = 2f32.powi(ev.clamp(-12, 12));
    let pixel = move |r, g, b, a: f32| {
        Rgba([
            tone(r, gain),
            tone(g, gain),
            tone(b, gain),
            (a * 255. + 0.5) as u8,
        ])
    };
    if exr {
        use exr::prelude::*;
        // Keep only sampled pixels, never allocate a float image per layer.
        let data = read()
            .no_deep_data()
            .largest_resolution_level()
            .rgba_channels(
                move |size, _| {
                    let (w, h) = fitted(size.width(), size.height(), edge);
                    (::image::RgbaImage::new(w, h), size)
                },
                move |(image, size), pos, (r, g, b, a): (f32, f32, f32, f32)| {
                    let sample = |i: usize, n: usize, limit: u32| {
                        let target = (i * limit as usize) / n;
                        ((target * n).div_ceil(limit as usize) == i).then_some(target as u32)
                    };
                    if let Some(y) = sample(pos.y(), size.height(), image.height()) {
                        if let Some(x) = sample(pos.x(), size.width(), image.width()) {
                            image.put_pixel(x, y, pixel(r, g, b, a));
                        }
                    }
                },
            )
            .first_valid_layer()
            .all_attributes()
            .non_parallel()
            .from_file(path)
            .ok()?;
        return Some(data.layer_data.channel_data.pixels.0);
    }
    let decoder = image::codecs::hdr::HdrDecoder::new(std::io::BufReader::new(
        std::fs::File::open(path).ok()?,
    ))
    .ok()?;
    if decoder.total_bytes() > 128 << 20 {
        return None;
    }
    let img = image::DynamicImage::from_decoder(decoder)
        .ok()?
        .into_rgb32f();
    let (w, h) = fitted(img.width() as usize, img.height() as usize, edge);
    Some(RgbaImage::from_fn(w, h, |x, y| {
        let p = img.get_pixel(
            (x as u64 * img.width() as u64 / w as u64) as u32,
            (y as u64 * img.height() as u64 / h as u64) as u32,
        );
        pixel(p[0], p[1], p[2], 1.)
    }))
}

fn decode(path: &Path, edge: u32, page: i32, ev: i32) -> Option<Frame> {
    let size = local(path)?;
    if !(1..=MAX_EDGE).contains(&edge) || page < 0 || size == 0 {
        return None;
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let embed = || crate::embedded::preview(path, edge);
    let raster =
        || crate::loader::thumbnail_image(path, edge as usize, &AtomicBool::new(false)).ok();
    let img = match ext.as_str() {
        "pdf" => return media(path, 1, edge, page),
        "doc" | "docx" | "docm" | "xls" | "xlsx" | "xlsm" | "ppt" | "pptx" | "pptm" => {
            let (img, n) = crate::office::preview(path, edge, page)?;
            return (n > page
                && img.width().min(img.height()) > 0
                && img.width().max(img.height()) <= edge)
                .then_some((img, n));
        }
        "ai" => {
            return media(path, 1, edge, page).or_else(|| {
                if page == 0 {
                    embed().map(|img| (img, 1))
                } else {
                    None
                }
            })
        }
        _ if page != 0 => return None,
        "mp4" | "mov" | "m4v" | "avi" | "mkv" | "webm" | "wmv" | "flv" | "ts" | "m2ts" | "mpg"
        | "mpeg" | "3gp" | "vob" | "mxf" => {
            return media(path, 2, edge, 0)
                .or_else(|| crate::video::preview(path, edge).map(|p| (p, 1)))
        }
        "svg" if size <= 8 << 20 => return media(path, 3, edge, 0),
        "exr" | "hdr" => floating(path, edge, ev, ext == "exr"),
        "psd" if edge > 512 => raster().or_else(embed),
        "psd" => embed().or_else(raster),
        "max" | "ma" | "mb" | "blend" | "fbx" | "obj" | "glb" | "vrm" | "psb" | "eps" => embed(),
        "heic" | "heif" | "avif" | "jpe" | "jfif" => raster(),
        _ if crate::is_supported(path) => raster(),
        _ => None,
    }?;
    (img.width() > 0 && img.height() > 0 && img.width().max(img.height()) <= edge)
        .then_some((img, 1))
}

// The channel supplies storage for edge * edge RGBA pixels. Each result is
// copied once, and the worker retains neither the path nor the output pointer.
#[no_mangle]
unsafe extern "C" fn imagei_decode_frame(
    name: *const u16,
    edge: i32,
    page: i32,
    ev: i32,
    rgba: *mut u8,
    width: *mut i32,
    height: *mut i32,
    pages: *mut i32,
) -> i32 {
    if name.is_null() || rgba.is_null() || !(1..=MAX_EDGE as i32).contains(&edge) {
        return 0;
    }
    let result = std::panic::catch_unwind(|| {
        let n = (0..32768).find(|&n| *name.add(n) == 0)?;
        let path = PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(name, n)));
        decode(&path, edge as u32, page, ev)
    });
    let Ok(Some((img, count))) = result else {
        return 0;
    };
    *width = img.width() as i32;
    *height = img.height() as i32;
    *pages = count;
    std::ptr::copy_nonoverlapping(img.as_ptr(), rgba, img.len());
    1
}

fn isolated(path: &Path, edge: u32, page: i32, ev: i32) -> Option<Frame> {
    let path = wide(path.as_os_str());
    let mut buffer = Vec::<u8>::with_capacity((edge * edge * 4) as usize);
    let (mut width, mut height, mut pages) = (0, 0, 1);
    // SAFETY: the channel validates geometry before copying to the caller.
    unsafe {
        if imagei_isolated(
            path.as_ptr(),
            edge as i32,
            page,
            ev,
            buffer.as_mut_ptr(),
            &mut width,
            &mut height,
            &mut pages,
        ) == 0
            || !(1..=edge as i32).contains(&width)
            || !(1..=edge as i32).contains(&height)
            || pages <= 0
        {
            return None;
        }
        buffer.set_len((width * height * 4) as usize);
    }
    Some((
        RgbaImage::from_raw(width as u32, height as u32, buffer)?,
        pages,
    ))
}

#[no_mangle]
unsafe extern "C" fn quick_decode(
    name: *const u16,
    edge: i32,
    page: i32,
    ev: i32,
    cache: i32,
    rgba: *mut *mut u8,
    width: *mut i32,
    height: *mut i32,
    pages: *mut i32,
) -> i32 {
    // Called with a live std::wstring and valid output slots from quick.cpp.
    if name.is_null() || !(1..=MAX_EDGE as i32).contains(&edge) {
        return 0;
    }
    let result = std::panic::catch_unwind(|| {
        let n = (0..32768).find(|&n| *name.add(n) == 0)?;
        let path = PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(name, n)));
        let size = local(&path)?;
        if cache != 0 {
            return media(&path, 0, edge.min(512) as u32, 0).or_else(|| {
                // A compact PSD resource makes the first paint independent
                // of a potentially very expensive flattened image.
                if path.extension()?.eq_ignore_ascii_case("psd") {
                    crate::embedded::preview(&path, edge as u32).map(|p| (p, 1))
                } else {
                    None
                }
            });
        }
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        if matches!(
            ext.as_str(),
            "ma" | "mb" | "obj" | "max" | "blend" | "glb" | "vrm" | "fbx" | "psb" | "eps"
        ) || size <= 8 << 20
            && matches!(
                ext.as_str(),
                "png" | "jpg" | "jpeg" | "bmp" | "webp" | "ico" | "tga" | "gif" | "apng" | "qoi"
            )
        {
            decode(&path, edge as u32, page, ev)
        } else {
            isolated(&path, edge as u32, page, ev)
        }
    });
    let Ok(Some((image, count))) = result else {
        return 0;
    };
    *width = image.width() as i32;
    *height = image.height() as i32;
    *pages = count;
    *rgba = Box::into_raw(image.into_raw().into_boxed_slice()).cast();
    1
}
#[no_mangle]
unsafe extern "C" fn quick_free(p: *mut u8, w: i32, h: i32) {
    if !p.is_null() {
        // The FFI caller returns the original dimensions and pointer once.
        drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(
            p,
            (w * h * 4) as usize,
        )));
    }
}

pub fn dispatch(args: &[OsString]) -> bool {
    let Some(mode) = args.first().and_then(|v| v.to_str()) else {
        return false;
    };
    match mode {
        "--archive-list" => {
            let code = args
                .get(1)
                .filter(|_| args.len() == 2)
                .and_then(|v| v.to_str()?.parse::<usize>().ok())
                .filter(|&section| section != 0)
                .map(|section| unsafe { quick_archive_list(section) })
                .unwrap_or(1);
            std::process::exit(code);
        }
        "--thumb-channel" => {
            let code = (|| {
                if args.len() != 5 {
                    return None;
                }
                let num = |n: usize| args[n].to_str()?.parse::<usize>().ok();
                let (map, request, done, limit) =
                    (num(1)?, num(2)?, num(3)?, u32::try_from(num(4)?).ok()?);
                if map == 0 || request == 0 || done == 0 || !matches!(limit, 512 | MAX_EDGE) {
                    return None;
                }
                Some(unsafe { imagei_run_channel(map, request, done, limit) })
            })()
            .unwrap_or(1);
            std::process::exit(code);
        }
        "--preview" | "--quick-listen" => {
            let name = if mode == "--preview" {
                let Some(path) = args.get(1).and_then(|p| std::path::absolute(p).ok()) else {
                    return true;
                };
                Some(wide(path.as_os_str()))
            } else {
                None
            };
            let store = crate::settings::Store::default();
            let opts = store.quick;
            let flags = opts.follow as i32
                | (opts.blur as i32) << 1
                | (store.is_light() as i32) << 2
                | (opts.cache as i32) << 3
                | ((store.theme == crate::settings::ThemeMode::System) as i32) << 4;
            let _ = crate::set_application_identity();
            let code = unsafe {
                quick_run(
                    name.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                    flags,
                )
            };
            if code != 0 {
                std::process::exit(code);
            }
            true
        }
        _ => false,
    }
}

#[cfg(test)]
#[path = "preview_tests.rs"]
mod tests;
