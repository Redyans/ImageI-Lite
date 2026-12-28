//! Shared additional still formats. Edge 0 means the original image, or the
//! best saved camera preview. GPU textures and RAW use format-specific readers.
use image::{Rgba, RgbaImage};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
pub(crate) fn dedicated(ext: &str) -> bool {
    matches!(
        ext,
        "ktx"
            | "ktx2"
            | "pvr"
            | "astc"
            | "cr2"
            | "cr3"
            | "nef"
            | "arw"
            | "dng"
            | "raf"
            | "jxl"
            | "jxr"
    )
}
pub(crate) fn decode(
    path: &Path,
    ext: &str,
    edge: u32,
    cancel: &AtomicBool,
) -> Result<RgbaImage, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("已取消".into());
    }
    let native = || {
        if edge == 0 {
            crate::wic::image(path, cancel).ok().flatten()
        } else {
            crate::wic::thumbnail(path, edge as usize, cancel)
                .ok()
                .flatten()
        }
    };
    let raw = matches!(ext, "cr2" | "cr3" | "nef" | "arw" | "dng" | "raf");
    let result = match ext {
        "ktx" | "ktx2" | "pvr" | "astc" => crate::textures::decode(path, edge),
        "jxl" => native().or_else(|| jxl(path, edge, cancel)),
        "jxr" => native(),
        _ if raw => crate::camera::decode(path, edge).or_else(native),
        _ => None,
    };
    if cancel.load(Ordering::Relaxed) {
        return Err("已取消".into());
    }
    result
        .filter(|i| {
            i.width().min(i.height()) > 0 && (edge == 0 || i.width().max(i.height()) <= edge)
        })
        .ok_or_else(|| {
            if raw {
                "未找到可读的相机预览，请检查 Windows RAW 图像扩展".into()
            } else {
                format!(
                    "无法预览 {}，请检查文件编码、尺寸和完整性",
                    ext.to_ascii_uppercase()
                )
            }
        })
}

fn jxl(path: &Path, edge: u32, cancel: &AtomicBool) -> Option<RgbaImage> {
    use jxl_oxide::{AllocTracker, JxlImage, PixelFormat};
    let size = path.metadata().ok()?.len();
    if size == 0 || size > 64 << 20 {
        return None;
    }
    let image = JxlImage::builder()
        .alloc_tracker(AllocTracker::with_limit(196 << 20))
        .open(path)
        .ok()?;
    let (w, h) = (image.width(), image.height());
    if w.min(h) == 0
        || w.max(h) > 65536
        || u64::from(w) * u64::from(h) > 32 << 20
        || matches!(image.pixel_format(), PixelFormat::Cmyk | PixelFormat::Cmyka)
        || cancel.load(Ordering::Relaxed)
    {
        return None;
    }
    let frame = image.render_frame(0).ok()?;
    let mut stream = frame.stream();
    let channels = stream.channels() as usize;
    if !(1..=4).contains(&channels) || stream.width() != w || stream.height() != h {
        return None;
    }
    let limit = if edge == 0 {
        w.max(h)
    } else {
        edge.min(w.max(h))
    };
    let scale = |side: u32| {
        ((side as u64 * limit as u64 + w.max(h) as u64 / 2) / w.max(h) as u64).max(1) as u32
    };
    let (tw, th) = (scale(w), scale(h));
    let mut out = RgbaImage::new(tw, th);
    let mut row = vec![0u8; w as usize * channels];
    let mut target = 0;
    for y in 0..h {
        if cancel.load(Ordering::Relaxed) || stream.write_to_buffer(&mut row) != row.len() {
            return None;
        }
        if target >= th || target as u64 * h as u64 / th as u64 != y as u64 {
            continue;
        }
        for x in 0..tw {
            let at = (x as u64 * w as u64 / tw as u64) as usize * channels;
            let p = &row[at..];
            let pixel = match channels {
                1 => [p[0], p[0], p[0], 255],
                2 => [p[0], p[0], p[0], p[1]],
                3 => [p[0], p[1], p[2], 255],
                _ => [p[0], p[1], p[2], p[3]],
            };
            out.put_pixel(x, target, Rgba(pixel));
        }
        target += 1;
    }
    (target == th).then_some(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_jxl_decodes_thumbnail_and_original() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/still.jxl");
        let cancel = AtomicBool::new(false);
        for (edge, size) in [(0, (16, 10)), (8, (8, 5))] {
            let img = jxl(&path, edge, &cancel).unwrap();
            assert_eq!(img.dimensions(), size);
            assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0, 255]);
        }
        assert!(decode(&path, "jxl", 8, &AtomicBool::new(true)).is_err());
    }
    #[test]
    fn explorer_quick_view_and_image_lists_agree() {
        let cpp = include_str!("../quick/quick.cpp");
        let mut types = std::collections::BTreeSet::new();
        for &(_, extensions) in crate::preview::GROUPS {
            for &ext in extensions {
                assert!(types.insert(ext), "{ext}");
                assert!(cpp.contains(&format!("L\".{ext}\"")), "{ext}");
            }
        }
        for ext in crate::IMAGE_EXTENSIONS {
            assert!(types.contains(&ext[1..]), "{ext}");
        }
    }
}
