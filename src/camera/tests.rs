use super::*;
use std::{fs, io::Write, path::PathBuf};

struct Sample(PathBuf);
impl Sample {
    fn new(ext: &str, data: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!(
            "相机 预览-{}-{:?}.{ext}",
            std::process::id(),
            std::thread::current().id()
        ));
        fs::write(&path, data).unwrap();
        Self(path)
    }
}
impl Drop for Sample {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
fn jpeg_data(w: u32, h: u32, color: [u8; 3]) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(w, h, image::Rgb(color));
    let mut bytes = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95)
        .encode_image(&image)
        .unwrap();
    bytes
}
fn word(data: &mut [u8], at: usize, n: u32) {
    data[at..at + 4].copy_from_slice(&n.to_le_bytes());
}
fn entry(data: &mut [u8], at: usize, tag: u16, kind: u16, n: u32, value: u32) {
    data[at..at + 2].copy_from_slice(&tag.to_le_bytes());
    data[at + 2..at + 4].copy_from_slice(&kind.to_le_bytes());
    word(data, at + 4, n);
    word(data, at + 8, value);
}
fn tiff_image(jpeg: &[u8], orientation: u16) -> Vec<u8> {
    let mut bytes = vec![0; 128];
    bytes[..4].copy_from_slice(b"II*\0");
    word(&mut bytes, 4, 8);
    bytes[8..10].copy_from_slice(&3u16.to_le_bytes());
    entry(&mut bytes, 10, 274, 3, 1, orientation as u32);
    entry(&mut bytes, 22, 513, 4, 1, 128);
    entry(&mut bytes, 34, 514, 4, 1, jpeg.len() as u32);
    bytes.extend(jpeg);
    bytes
}

#[test]
fn tiff_camera_previews_respect_orientation_and_thumbnail_size() {
    let bytes = tiff_image(&jpeg_data(80, 40, [255, 0, 0]), 6);
    for ext in ["cr2", "nef", "arw", "dng"] {
        let sample = Sample::new(ext, &bytes);
        let image = decode(&sample.0, 0).unwrap();
        assert_eq!(image.dimensions(), (40, 80));
        assert!(image[(2, 2)][0] > 245 && image[(2, 2)][1] < 10);
        assert_eq!(decode(&sample.0, 20).unwrap().dimensions(), (10, 20));
    }
}

#[test]
fn explicit_jpeg_orientation_prevents_outer_double_rotation() {
    let original = jpeg_data(80, 40, [0, 255, 0]);
    let mut exif = tiff_image(&[], 1);
    exif.truncate(8 + 2 + 3 * 12 + 4);
    let mut jpeg = vec![255, 216, 255, 225];
    jpeg.extend(((exif.len() + 8) as u16).to_be_bytes());
    jpeg.extend(b"Exif\0\0");
    jpeg.extend(exif);
    jpeg.extend(&original[2..]);
    let sample = Sample::new("arw", &tiff_image(&jpeg, 6));
    assert_eq!(decode(&sample.0, 0).unwrap().dimensions(), (80, 40));
}

#[test]
fn raf_reads_only_declared_preview_region() {
    let jpeg = jpeg_data(90, 60, [0, 0, 255]);
    let mut bytes = vec![0; 120];
    bytes[..16].copy_from_slice(b"FUJIFILMCCD-RAW ");
    bytes[84..88].copy_from_slice(&120u32.to_be_bytes());
    bytes[88..92].copy_from_slice(&(jpeg.len() as u32).to_be_bytes());
    bytes.extend(jpeg);
    let sample = Sample::new("raf", &bytes);
    assert_eq!(decode(&sample.0, 30).unwrap().dimensions(), (30, 20));
    bytes[88..92].copy_from_slice(&u32::MAX.to_be_bytes());
    fs::write(&sample.0, bytes).unwrap();
    assert!(decode(&sample.0, 30).is_none());
}

fn atom(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut bytes = ((data.len() + 8) as u32).to_be_bytes().to_vec();
    bytes.extend(kind);
    bytes.extend(data);
    bytes
}

#[test]
fn cr3_skips_large_raw_payload_and_reads_later_preview() {
    let jpeg = jpeg_data(180, 90, [255, 0, 0]);
    let mut preview = vec![0; 16];
    preview.extend(jpeg);
    let mut container = vec![0; 16];
    container.extend(atom(b"PRVW", &preview));
    let sample = Sample::new("cr3", &atom(b"ftyp", b"crx \0\0\0\0"));
    let mut file = fs::OpenOptions::new()
        .append(true)
        .write(true)
        .open(&sample.0)
        .unwrap();
    file.write_all(&(32u32 * MIB as u32).to_be_bytes()).unwrap();
    file.write_all(b"mdat").unwrap();
    drop(file);
    let mut file = fs::OpenOptions::new().write(true).open(&sample.0).unwrap();
    file.seek(SeekFrom::Start(16 + 32 * MIB as u64)).unwrap();
    file.write_all(&atom(b"uuid", &container)).unwrap();
    drop(file);
    assert_eq!(decode(&sample.0, 60).unwrap().dimensions(), (60, 30));
}

#[test]
fn nikon_maker_note_offsets_have_their_own_tiff_base() {
    let jpeg = jpeg_data(80, 50, [0, 0, 255]);
    let maker = tiff_image(&jpeg, 1);
    let mut bytes = vec![0; 256];
    bytes[..4].copy_from_slice(b"II*\0");
    word(&mut bytes, 4, 8);
    bytes[8..10].copy_from_slice(&1u16.to_le_bytes());
    entry(&mut bytes, 10, 37500, 7, (maker.len() + 10) as u32, 256);
    bytes.extend(b"Nikon\0\x02\0\0\0");
    bytes.extend(maker);
    let sample = Sample::new("nef", &bytes);
    assert_eq!(decode(&sample.0, 0).unwrap().dimensions(), (80, 50));
}

#[test]
fn next_ifd_prefers_smallest_sufficient_jpeg_and_full_uses_largest() {
    let small = jpeg_data(80, 40, [255, 0, 0]);
    let large = jpeg_data(320, 160, [0, 0, 255]);
    let mut bytes = tiff_image(&small, 1);
    let next = bytes.len() as u32;
    word(&mut bytes, 46, next);
    let mut directory = vec![0; 30];
    directory[..2].copy_from_slice(&2u16.to_le_bytes());
    entry(&mut directory, 2, 513, 4, 1, next + 30);
    entry(&mut directory, 14, 514, 4, 1, large.len() as u32);
    bytes.extend(directory);
    bytes.extend(large);
    let sample = Sample::new("dng", &bytes);
    assert!(decode(&sample.0, 60).unwrap()[(0, 0)][0] > 245);
    assert!(decode(&sample.0, 120).unwrap()[(0, 0)][2] > 245);
    assert_eq!(decode(&sample.0, 0).unwrap().dimensions(), (320, 160));
}

#[test]
fn big_endian_subifd_jpeg_strip_is_read() {
    let jpeg = jpeg_data(40, 20, [255, 0, 0]);
    let mut bytes = vec![0; 128];
    bytes[..8].copy_from_slice(b"MM\0*\0\0\0\x08");
    bytes[8..10].copy_from_slice(&1u16.to_be_bytes());
    let row = |data: &mut [u8], at: usize, tag: u16, kind: u16, value: u32| {
        data[at..at + 2].copy_from_slice(&tag.to_be_bytes());
        data[at + 2..at + 4].copy_from_slice(&kind.to_be_bytes());
        data[at + 4..at + 8].copy_from_slice(&1u32.to_be_bytes());
        if kind == 3 {
            data[at + 8..at + 10].copy_from_slice(&(value as u16).to_be_bytes());
        } else {
            data[at + 8..at + 12].copy_from_slice(&value.to_be_bytes());
        }
    };
    row(&mut bytes, 10, 330, 4, 32);
    bytes[32..34].copy_from_slice(&4u16.to_be_bytes());
    row(&mut bytes, 34, 259, 3, 7);
    row(&mut bytes, 46, 262, 3, 6);
    row(&mut bytes, 58, 273, 4, 128);
    row(&mut bytes, 70, 279, 4, jpeg.len() as u32);
    bytes.extend(jpeg);
    let sample = Sample::new("dng", &bytes);
    assert_eq!(decode(&sample.0, 0).unwrap().dimensions(), (40, 20));
}

#[test]
fn cyclic_directories_invalid_offsets_and_lossless_sensor_jpeg_are_bounded() {
    let mut bytes = tiff_image(&jpeg_data(20, 10, [0, 0, 255]), 1);
    word(&mut bytes, 46, 8);
    let sample = Sample::new("cr2", &bytes);
    assert!(decode(&sample.0, 20).is_some());
    word(&mut bytes, 42, u32::MAX);
    fs::write(&sample.0, &bytes).unwrap();
    assert!(decode(&sample.0, 20).is_none());
    let lossless = [255, 216, 255, 195, 0, 8, 12, 0, 40, 0, 80, 1, 255, 217];
    assert!(jpeg_dimensions(&lossless).is_none());
    let sample = Sample::new("cr3", &atom(b"ftyp", b"crx \0\0\0\0"));
    assert!(decode(&sample.0, 20).is_none());
}
