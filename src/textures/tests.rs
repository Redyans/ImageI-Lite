use super::*;
use std::{
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new(ext: &str, bytes: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!(
            "imagei-texture-{}-{}.{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            ext
        ));
        std::fs::write(&path, bytes).unwrap();
        Self(path)
    }
    fn image(&self, edge: u32) -> RgbaImage {
        decode(&self.0, edge).expect("valid texture")
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn set32(b: &mut [u8], at: usize, n: u32) {
    b[at..at + 4].copy_from_slice(&n.to_le_bytes());
}
fn set64(b: &mut [u8], at: usize, n: u64) {
    b[at..at + 8].copy_from_slice(&n.to_le_bytes());
}
fn ktx_header(w: u32, h: u32, ty: u32, format: u32, internal: u32, levels: u32) -> Vec<u8> {
    let mut b = vec![0; 64];
    b[..12].copy_from_slice(b"\xabKTX 11\xbb\r\n\x1a\n");
    for (at, n) in [
        (12, 0x04030201),
        (16, ty),
        (20, 1),
        (24, format),
        (28, internal),
        (32, format),
        (36, w),
        (40, h),
        (52, 1),
        (56, levels),
    ] {
        set32(&mut b, at, n);
    }
    b
}
fn mip(b: &mut Vec<u8>, data: &[u8]) {
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    b.extend_from_slice(data);
    while b.len() % 4 != 0 {
        b.push(0);
    }
}
fn ktx2_header(
    w: u32,
    h: u32,
    format: u32,
    compression: u32,
    payload: &[u8],
    unpacked: usize,
) -> Vec<u8> {
    let mut b = vec![0; 104];
    b[..12].copy_from_slice(b"\xabKTX 20\xbb\r\n\x1a\n");
    for (at, n) in [
        (12, format),
        (16, 1),
        (20, w),
        (24, h),
        (36, 1),
        (40, 1),
        (44, compression),
    ] {
        set32(&mut b, at, n);
    }
    set64(&mut b, 80, 104);
    set64(&mut b, 88, payload.len() as u64);
    set64(&mut b, 96, unpacked as u64);
    b.extend_from_slice(payload);
    b
}
fn pvr_header(w: u32, h: u32, format: u64, levels: u32) -> Vec<u8> {
    let mut b = vec![0; 52];
    b[..4].copy_from_slice(b"PVR\x03");
    set64(&mut b, 8, format);
    for (at, n) in [(24, h), (28, w), (32, 1), (36, 1), (40, 1), (44, levels)] {
        set32(&mut b, at, n);
    }
    b
}

#[test]
fn ktx_mips_and_padded_rgb_rows_preserve_channels() {
    let mut b = ktx_header(4, 4, 0x1401, 0x1907, 0x8051, 2);
    mip(&mut b, &[255, 0, 0].repeat(16));
    mip(
        &mut b,
        &[0, 255, 0, 0, 0, 255, 0, 0, 255, 255, 255, 1, 2, 3, 0, 0],
    );
    let f = Fixture::new("ktx", &b);
    let img = f.image(2);
    assert_eq!(img.dimensions(), (2, 2));
    assert_eq!(img[(0, 0)].0, [0, 255, 0, 255]);
    assert_eq!(img[(1, 0)].0, [0, 0, 255, 255]);
    assert_eq!(img[(1, 1)].0, [1, 2, 3, 255]);
    assert_eq!(f.image(0)[(3, 3)].0, [255, 0, 0, 255]);
}
#[test]
fn ktx_orientation_and_swizzle_are_applied() {
    let mut meta = Vec::new();
    for data in [
        b"KTXorientation\0S=r,T=u\0".as_slice(),
        b"KTXswizzle\0bgra\0",
    ] {
        mip(&mut meta, data);
    }
    let mut b = ktx_header(1, 2, 0x1401, 0x1908, 0x8058, 1);
    set32(&mut b, 60, meta.len() as u32);
    b.extend(meta);
    mip(&mut b, &[255, 0, 0, 130, 0, 0, 255, 230]);
    let f = Fixture::new("ktx", &b);
    let img = f.image(0);
    assert_eq!(img[(0, 0)].0, [255, 0, 0, 230]);
    assert_eq!(img[(0, 1)].0, [0, 0, 255, 130]);
}
#[test]
fn ktx2_bc1_alpha_and_zlib_rgba() {
    let mut block = [0; 8];
    block[4..].fill(255);
    let f = Fixture::new("ktx2", &ktx2_header(4, 4, 133, 0, &block, 8));
    assert_eq!(f.image(4)[(1, 1)].0, [0, 0, 0, 0]);
    let source = [13, 27, 42, 99].repeat(16);
    let mut compressor = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    compressor.write_all(&source).unwrap();
    let payload = compressor.finish().unwrap();
    let f = Fixture::new("ktx2", &ktx2_header(4, 4, 37, 3, &payload, source.len()));
    assert_eq!(f.image(2)[(1, 1)].0, [13, 27, 42, 99]);
}
#[test]
fn ktx2_zstd_raw_frame_and_expansion_limits() {
    // Zstandard single segment, 16 content bytes, one last raw block.
    let rgba = [4, 8, 12, 16].repeat(4);
    let mut payload = vec![0x28, 0xb5, 0x2f, 0xfd, 0x20, 16, 0x81, 0, 0];
    payload.extend_from_slice(&rgba);
    assert!(zstd_window_ok(&payload, 16));
    let f = Fixture::new("ktx2", &ktx2_header(2, 2, 37, 2, &payload, 16));
    assert_eq!(f.image(0)[(1, 0)].0, [4, 8, 12, 16]);
    assert!(!zstd_window_ok(
        &[0x28, 0xb5, 0x2f, 0xfd, 0, 0xff],
        MAX_PAYLOAD
    ));
    let f = Fixture::new(
        "ktx2",
        &ktx2_header(2, 2, 37, 2, &payload, MAX_PAYLOAD as usize + 1),
    );
    assert!(decode(&f.0, 128).is_none());
}
#[test]
fn pvr_rgba_bgra_and_mip_offsets() {
    let pixel =
        u64::from(u32::from_le_bytes(*b"bgra")) | (u64::from(u32::from_le_bytes([8; 4])) << 32);
    let mut b = pvr_header(4, 4, pixel, 2);
    b.extend([33, 22, 11, 44].repeat(16));
    b.extend([9, 8, 7, 6].repeat(4));
    let f = Fixture::new("pvr", &b);
    assert_eq!(f.image(2)[(1, 1)].0, [7, 8, 9, 6]);
    assert_eq!(f.image(0)[(2, 3)].0, [11, 22, 33, 44]);
}
#[test]
fn astc_void_extent_and_pvr_pvrtc_minimum_dimensions() {
    let mut b = vec![0x13, 0xab, 0xa1, 0x5c, 4, 4, 1, 4, 0, 0, 4, 0, 0, 1, 0, 0];
    let mut block = [255; 16];
    block[0] = 0xfc;
    block[1] = 0xfd;
    block[9] = 200;
    block[11] = 100;
    block[13] = 50;
    block[15] = 240;
    b.extend(block);
    let f = Fixture::new("astc", &b);
    assert_eq!(f.image(3)[(2, 2)].0, [200, 100, 50, 240]);
    let mut b = pvr_header(2, 2, 3, 1);
    b.extend([0; 32]);
    let f = Fixture::new("pvr", &b);
    assert_eq!(f.image(0).dimensions(), (2, 2));
}
#[test]
fn float_half_and_packed_formats() {
    let mut out = [0; 144];
    formats::vk(97)
        .unwrap()
        .decode(&[0, 0x3c, 0, 0x38, 0, 0, 0, 0x3c], &mut out)
        .unwrap();
    assert_eq!(convert(out[0], false, *b"rgba").0, [255, 128, 0, 255]);
    formats::vk(4)
        .unwrap()
        .decode(&[0, 0xf8], &mut out)
        .unwrap();
    assert_eq!(convert(out[0], false, *b"rgba").0, [255, 0, 0, 255]);
}
#[test]
fn large_texture_samples_rows_without_full_image_allocation() {
    let width = 16384;
    let height = 16384;
    let mut b = ktx_header(width, height, 0x1401, 0x1908, 0x8058, 1);
    b.extend((width * height * 4).to_le_bytes());
    let f = Fixture::new("ktx", &b);
    let file = std::fs::OpenOptions::new().write(true).open(&f.0).unwrap();
    file.set_len(68 + u64::from(width) * u64::from(height) * 4)
        .unwrap();
    drop(file);
    assert!(decode(&f.0, 0).is_none());
    assert_eq!(f.image(32).dimensions(), (32, 32));
}

#[test]
fn signed_bc5_channels_and_pvr_orientation() {
    let mut b = [0; 16];
    b[0] = 127;
    b[8] = 129;
    let f = Fixture::new("ktx2", &ktx2_header(4, 4, 142, 0, &b, 16));
    assert_eq!(f.image(4)[(0, 0)].0, [255, 0, 0, 255]);
    let pixel =
        u64::from(u32::from_le_bytes(*b"rgba")) | (u64::from(u32::from_le_bytes([8; 4])) << 32);
    let mut b = pvr_header(1, 2, pixel, 1);
    set32(&mut b, 48, 15);
    b.extend(0x03525650u32.to_le_bytes());
    b.extend(3u32.to_le_bytes());
    b.extend(3u32.to_le_bytes());
    b.extend([0, 2, 0]);
    b.extend([255, 0, 0, 255, 0, 0, 255, 255]);
    let f = Fixture::new("pvr", &b);
    assert_eq!(f.image(0)[(0, 0)].0, [0, 0, 255, 255]);
}
#[test]
fn invalid_headers_indices_and_truncation_are_rejected() {
    let mut b = ktx2_header(2, 2, 37, 0, &[0; 16], 16);
    set64(&mut b, 80, u64::MAX - 8);
    let f = Fixture::new("ktx2", &b);
    assert!(decode(&f.0, 128).is_none());
    let mut b = ktx_header(4, 4, 0, 0, 0x83f1, 99);
    mip(&mut b, &[0; 8]);
    let f = Fixture::new("ktx", &b);
    assert!(decode(&f.0, 128).is_none());
    let f = Fixture::new("pvr", &[0; 52]);
    assert!(decode(&f.0, 128).is_none());
    let f = Fixture::new(
        "astc",
        &[0x13, 0xab, 0xa1, 0x5c, 4, 4, 1, 4, 0, 0, 4, 0, 0, 1, 0, 0],
    );
    assert!(decode(&f.0, 128).is_none());
}
