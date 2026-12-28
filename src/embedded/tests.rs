use super::*;
use image::Rgba;
use std::io::Write;

struct Sample(std::path::PathBuf);

impl Sample {
    fn new(ext: &str, data: &[u8]) -> Self {
        static NO: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = NO.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("ImageILite-场景 预览-{}-{id}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("模型.最终").with_added_extension(ext);
        std::fs::write(&path, data).unwrap();
        Self(path)
    }
    fn read(&self) -> Preview {
        preview(&self.0, 128)
    }
}
impl Drop for Sample {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.0.parent().unwrap());
    }
}

fn png() -> Vec<u8> {
    let img = RgbaImage::from_pixel(8, 4, Rgba([255, 0, 0, 255]));
    let mut raw = Cursor::new(Vec::new());
    img.write_to(&mut raw, ImageFormat::Png).unwrap();
    raw.into_inner()
}

#[test]
fn explicit_sibling_before_same_stem_jpeg_and_no_document_paths() {
    let obj = Sample::new("obj", b"mtllib ../../other.png");
    assert!(obj.read().is_none());
    std::fs::write(obj.0.with_extension("png"), png()).unwrap();
    assert_eq!(preview(&obj.0, 4).unwrap().dimensions(), (4, 2));
    image::RgbImage::new(3, 2)
        .save(obj.0.with_extension("preview.jpg"))
        .unwrap();
    assert_eq!(obj.read().unwrap().dimensions(), (3, 2));
    std::fs::write(obj.0.with_added_extension("png"), png()).unwrap();
    assert_eq!(obj.read().unwrap().dimensions(), (8, 4));
}

#[test]
fn blender_5_large_block_header_and_oversize_rejection() {
    let mut raw = b"BLENDER17-01v0500TEST".to_vec();
    raw.extend([0; 12]);
    raw.extend(12_u64.to_le_bytes());
    raw.extend(1_u64.to_le_bytes());
    raw.extend(1_u32.to_le_bytes());
    raw.extend(1_u32.to_le_bytes());
    raw.extend([17, 18, 19, 255]);
    let scene = Sample::new("blend", &raw);
    assert_eq!(
        scene.read().unwrap().get_pixel(0, 0),
        &Rgba([17, 18, 19, 255])
    );
    raw[17 + 16 + 4] = 1;
    assert!(Sample::new("blend", &raw).read().is_none());
}

#[test]
fn maya_inline_and_swatch_bgr() {
    let ma = Sample::new(
        "ma",
        format!("fileInfo \"thumbnail\" \"{}\";", STANDARD.encode(png())).as_bytes(),
    );
    assert_eq!(ma.read().unwrap().dimensions(), (8, 4));
    let mb = Sample::new("mb", b"FOR4\0\0\0\0MB");
    let folder = mb.0.parent().unwrap().join(".mayaSwatches");
    std::fs::create_dir(&folder).unwrap();
    let mut raw = b"FOR4\0\0\0\x40CIMGTBHD\0\0\0\x18".to_vec();
    for x in [1u32, 1, 0x10001, 1, 1, 0] {
        raw.extend(x.to_be_bytes());
    }
    raw.extend_from_slice(b"FOR4\0\0\0\x18TBMPRGBA\0\0\0\x0b");
    raw.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 255, 0]);
    std::fs::write(folder.join("模型.最终.mb.swatch"), raw).unwrap();
    assert_eq!(mb.read().unwrap().get_pixel(0, 0), &Rgba([255, 0, 0, 255]));
}

#[test]
fn blender_reads_render_and_test_blocks_with_vertical_flip() {
    let mut raw = b"BLENDER-v402".to_vec();
    raw.extend_from_slice(b"REND\x04\0\0\0");
    raw.extend([0; 20]);
    raw.extend_from_slice(b"TEST\x10\0\0\0");
    raw.extend([0; 16]);
    raw.extend(1u32.to_le_bytes());
    raw.extend(2u32.to_le_bytes());
    raw.extend([0, 0, 255, 255, 255, 0, 0, 255]);
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gz.write_all(&raw).unwrap();
    for data in [raw, gz.finish().unwrap()] {
        let scene = Sample::new("blend", &data);
        assert_eq!(
            scene.read().unwrap().get_pixel(0, 0),
            &Rgba([255, 0, 0, 255])
        );
    }
}

#[test]
fn photoshop_skips_metadata_decodes_psb_and_psd() {
    let mut jpeg = Cursor::new(Vec::new());
    image::RgbImage::new(5, 3)
        .write_to(&mut jpeg, ImageFormat::Jpeg)
        .unwrap();
    let mut section = b"8BIM\x04\x0f\0\0\0\0\0\x03abc\0".to_vec();
    section.extend_from_slice(b"8BIM\x04\x0c\0\0");
    section.extend((28 + jpeg.get_ref().len() as u32).to_be_bytes());
    section.extend(1u32.to_be_bytes());
    section.extend([0; 24]);
    section.extend(jpeg.into_inner());
    for (ext, version) in [("psb", 2u8), ("psd", 1u8)] {
        let mut data = b"8BPS\0".to_vec();
        data.push(version);
        data.extend([0; 24]);
        data.extend((section.len() as u32).to_be_bytes());
        data.extend(&section);
        assert_eq!(Sample::new(ext, &data).read().unwrap().dimensions(), (5, 3));
    }
}

#[test]
fn glb_uses_explicit_named_preview_only() {
    let png = png();
    for name in ["thumbnail", "albedo"] {
        let mut json = serde_json::json!({"images":[{"name":name,"bufferView":0}],
            "bufferViews":[{"buffer":0,"byteOffset":4,"byteLength":png.len()}]})
        .to_string();
        while json.len() % 4 != 0 {
            json.push(' ');
        }
        let mut data = b"glTF\x02\0\0\0".to_vec();
        data.extend(((32 + json.len() + png.len()) as u32).to_le_bytes());
        data.extend((json.len() as u32).to_le_bytes());
        data.extend(b"JSON");
        data.extend(json.as_bytes());
        data.extend((4 + png.len() as u32).to_le_bytes());
        data.extend(b"BIN\0\0\0\0\0");
        data.extend(&png);
        assert_eq!(
            Sample::new("glb", &data).read().is_some(),
            name == "thumbnail"
        );
    }
}

#[test]
fn embedded_fbx_and_xmp() {
    let mut data = b"Kaydara FBX Binary  \0\x09Thumbnail\0\x05ImageR".to_vec();
    data.extend((64u32 * 64 * 3).to_le_bytes());
    data.extend([0; 64 * 64 * 3]);
    assert_eq!(
        Sample::new("fbx", &data).read().unwrap().dimensions(),
        (64, 64)
    );
    let xmp = format!(
        "<xmpGImg:image>&#xA;{}</xmpGImg:image>",
        STANDARD.encode(png())
    );
    assert_eq!(
        Sample::new("ai", xmp.as_bytes())
            .read()
            .unwrap()
            .dimensions(),
        (8, 4)
    );
}

fn put(out: &mut [u8], i: usize, v: u32) {
    out[i..i + 4].copy_from_slice(&v.to_le_bytes());
}

#[test]
fn max_reads_ole_property_dib_and_rejects_fat_cycle() {
    let mut cfb = vec![0; 11 * 512];
    cfb[..8].copy_from_slice(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1");
    cfb[30] = 9;
    cfb[32] = 6;
    put(&mut cfb, 44, 1);
    put(&mut cfb, 48, 1);
    put(&mut cfb, 56, 4096);
    put(&mut cfb, 76, 0);
    for id in 2..9 {
        put(&mut cfb, 512 + 4 * id, id as u32 + 1);
    }
    let dir = &mut cfb[1024..1536];
    dir[66] = 5;
    let entry = &mut dir[128..];
    let name = "\u{5}SummaryInformation\0";
    for (i, c) in name.bytes().enumerate() {
        entry[2 * i] = c;
    }
    entry[64] = 2 * name.len() as u8;
    entry[66] = 2;
    put(entry, 116, 2);
    put(entry, 120, 4096);
    let summary = &mut cfb[1536..];
    summary[..2].copy_from_slice(&[0xfe, 0xff]);
    put(summary, 24, 1);
    put(summary, 44, 48);
    let sec = &mut summary[48..];
    put(sec, 0, 76);
    put(sec, 4, 1);
    put(sec, 8, 17);
    put(sec, 12, 16);
    let prop = &mut sec[16..];
    put(prop, 0, 71);
    put(prop, 4, 52);
    put(prop, 8, u32::MAX);
    put(prop, 12, 8);
    let dib = &mut prop[16..];
    put(dib, 0, 40);
    put(dib, 4, 1);
    put(dib, 8, 1);
    put(dib, 12, 24 << 16 | 1);
    dib[42] = 255;
    assert_eq!(
        Sample::new("max", &cfb).read().unwrap().get_pixel(0, 0),
        &Rgba([255, 0, 0, 255])
    );
    put(&mut cfb, 520, 2);
    assert!(Sample::new("max", &cfb).read().is_none());
}

#[test]
fn corrupt_lengths_stop_before_read_or_allocation() {
    assert!(bytes(Cursor::new([]), usize::MAX).is_none());
    for (ext, head) in [
        ("ma", b"fileInfo \"thumbnail\" \"iVBORw0KGgo".as_slice()),
        ("fbx", b"Kaydara FBX Binary  Thumbnail\x05Imagei"),
        ("blend", b"BLENDER-v401TEST"),
        ("psb", b"8BPS\0\x02"),
        ("glb", b"glTF\x02\0\0\0"),
        ("max", b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1"),
        ("ai", b"\xc5\xd0\xd3\xc6"),
    ] {
        let mut bad = head.to_vec();
        bad.extend([0xff; 1024]);
        assert!(Sample::new(ext, &bad).read().is_none());
    }
}
