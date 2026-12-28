use super::*;
use std::fs;

struct Fixture(PathBuf);
impl Fixture {
    fn new(ext: &str) -> Self {
        Self(std::env::temp_dir().join(format!(
            "预览 样本-{}-{:?}.{ext}",
            std::process::id(),
            std::thread::current().id()
        )))
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
fn transport_validates_geometry_and_locality() {
    let image = Fixture::new("png");
    RgbaImage::from_pixel(120, 50, Rgba([255, 0, 9, 65]))
        .save(&image.0)
        .unwrap();
    let path = wide(image.0.as_os_str());
    let mut buffer = vec![0u8; 120 * 120 * 4 + 8];
    let (mut w, mut h, mut n) = (0, 0, 0);
    for edge in [0, -1, 2561, 120] {
        let result = unsafe {
            imagei_decode_frame(
                path.as_ptr(),
                edge,
                0,
                0,
                buffer.as_mut_ptr(),
                &mut w,
                &mut h,
                &mut n,
            )
        };
        assert_eq!(result, if edge == 120 { 1 } else { 0 });
    }
    assert_eq!((w, h, n), (120, 50, 1));
    assert_eq!(&buffer[..4], &[255, 0, 9, 65]);
    assert!(buffer[120 * 50 * 4..].iter().all(|n| *n == 0));
    assert!(local(Path::new(r"\\server\share\pic.jpg")).is_none());
    assert!(local(Path::new(r"c:\test.png:stream")).is_none());
}
#[test]
fn wic_decodes_real_pixels_for_both_thumbnail_and_quick_view() {
    let file = Fixture::new("png");
    let rgba = Rgba([121, 22, 43, 165]);
    RgbaImage::from_pixel(720, 360, rgba).save(&file.0).unwrap();
    for edge in [128, 512, 1024] {
        let (img, n) = decode(&file.0, edge, 0, 0).unwrap();
        assert_eq!(n, 1);
        assert_eq!(img.dimensions(), (edge.min(720), edge.min(720) / 2));
        // WIC resizes through premultiplied samples. Undoing that conversion
        // can round an RGB component by one. Native-size pixels must be exact.
        let p = img[(0, 0)];
        assert_eq!(p[3], rgba[3]);
        if edge >= 720 {
            assert_eq!(p, rgba);
        } else {
            assert!((0..3).all(|c| p[c].abs_diff(rgba[c]) <= 1));
        }
    }
    assert!(decode(&file.0, 0, 0, 0).is_none());
    assert!(decode(&file.0, 128, 1, 0).is_none());
    let name = wide(file.0.as_os_str());
    let (mut output, mut w, mut h, mut n) = (std::ptr::null_mut(), 0, 0, 0);
    unsafe {
        assert_eq!(
            quick_decode(
                name.as_ptr(),
                576,
                0,
                0,
                0,
                &mut output,
                &mut w,
                &mut h,
                &mut n
            ),
            1
        );
        assert_eq!((w, h, n), (576, 288, 1));
        let p = std::slice::from_raw_parts(output, 4);
        assert_eq!(p[3], rgba[3]);
        assert!((0..3).all(|c| p[c].abs_diff(rgba[c]) <= 1));
        quick_free(output, w, h);
    }
}
#[test]
fn exr_and_hdr_exposure_changes_light_and_preserves_alpha() {
    let sample = Fixture::new("exr");
    exr::prelude::write_rgba_file(&sample.0, 64, 32, |_, _| (0.25f32, 0.5f32, 1f32, 0.5f32))
        .unwrap();
    let (dark, _) = decode(&sample.0, 45, 0, -1).unwrap();
    let (bright, _) = decode(&sample.0, 45, 0, 1).unwrap();
    assert_eq!(bright.dimensions(), (45, 23));
    assert!(bright
        .pixels()
        .zip(dark.pixels())
        .all(|(a, b)| a[0] > b[0] && a[3] == 128));
    let hdr = Fixture::new("hdr");
    image::codecs::hdr::HdrEncoder::new(fs::File::create(&hdr.0).unwrap())
        .encode(&[image::Rgb([0.75f32, 0.4, 0.1]); 32], 8, 4)
        .unwrap();
    let a = decode(&hdr.0, 4, 0, -1).unwrap().0;
    let b = decode(&hdr.0, 4, 0, 1).unwrap().0;
    assert!(a[(0, 0)][1] < b[(0, 0)][1]);
}
#[test]
fn svg_preserves_aspect_ratio_color_and_alpha() {
    let file = Fixture::new("svg");
    fs::write(&file.0,br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 60"><rect width="60" height="60" fill="red"/></svg>"#).unwrap();
    let (image, _) = decode(&file.0, 192, 0, 0).expect("Windows Direct2D SVG");
    assert_eq!(image.dimensions(), (192, 96));
    assert_eq!(image[(45, 30)], Rgba([255, 0, 0, 255]));
    assert_eq!(image[(160, 30)][3], 0);
}

#[test]
fn pdf_renders_requested_page_only_and_rejects_bad_page() {
    let file = Fixture::new("pdf");
    let mut doc = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for body in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << >> /Contents 5 0 R >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 200] /Resources << >> /Contents 6 0 R >>",
        "<< /Length 25 >>\nstream\n1 0 0 rg 0 0 200 100 re f\nendstream",
        "<< /Length 25 >>\nstream\n0 0 1 rg 0 0 100 200 re f\nendstream",
    ] {
        offsets.push(doc.len());
        doc.push_str(&format!("{} 0 obj\n{body}\nendobj\n", offsets.len()));
    }
    let xref = doc.len();
    doc.push_str("xref\n0 7\n0000000000 65535 f \n");
    for o in offsets {
        doc.push_str(&format!("{o:010} 00000 n \n"));
    }
    doc.push_str(&format!(
        "trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"
    ));
    fs::write(&file.0, doc).unwrap();
    let (first, pages) = decode(&file.0, 240, 0, 0).expect("Windows PDF first page");
    assert_eq!((first.dimensions(), pages), ((240, 120), 2));
    assert_eq!(first[(36, 50)], Rgba([255, 0, 0, 255]));
    let (second, _) = decode(&file.0, 240, 1, 0).unwrap();
    assert_eq!(second.dimensions(), (120, 240));
    assert_eq!(second[(36, 50)], Rgba([0, 0, 255, 255]));
    assert!(decode(&file.0, 240, 2, 0).is_none());
}

#[test]
fn old_preferences_load_and_new_ones_round_trip() {
    let file = Fixture::new("json");
    fs::write(
        &file.0,
        br#"{"schema_version":1,"theme":"dark","thumbnail_strip":false}"#,
    )
    .unwrap();
    let mut store = crate::settings::Store::isolated(file.0.clone());
    assert_eq!(store.quick, crate::settings::Quick::default());
    let prefs = crate::settings::Quick {
        follow: false,
        blur: false,
        cache: false,
    };
    store.set_quick(prefs).unwrap();
    let store = crate::settings::Store::isolated(file.0.clone());
    assert_eq!(store.quick, prefs);
    assert!(!store.thumbnail_strip);
    assert!(!store.is_light());
}
