//! Bounded, read-only Office previews. No Office automation, scripts, formulas,
//! external relationships or embedded objects are executed.
use image::{ImageReader, RgbaImage};
use std::{
    fs::File,
    io::{Cursor, Read},
    os::windows::fs::MetadataExt,
    path::Path,
};

mod binary;
mod ooxml;
#[cfg(test)]
mod tests;

const MAX_PART: usize = 16 << 20;
const MAX_TEXT: usize = 250_000;
const MAX_PAGES: usize = 256;
type Preview = Option<(RgbaImage, i32)>;

#[derive(Clone, Debug)]
struct Page {
    title: String,
    body: String,
    // 0 document, 1 slide, 2 worksheet. Document colors are intentional.
    kind: u32,
}

extern "C" {
    fn imagei_office_draw(
        title: *const u16,
        text: *const u16,
        kind: u32,
        edge: u32,
        page: u32,
        pages: u32,
        out: *mut u8,
        width: *mut u32,
        height: *mut u32,
    ) -> i32;
}

pub(crate) fn preview(path: &Path, edge: u32, page: i32) -> Preview {
    if !(1..=2560).contains(&edge) || page < 0 {
        return None;
    }
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > (1 << 30) || meta.file_attributes() & 0x441400 != 0 {
        return None;
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let mut file = File::open(path).ok()?;
    let mut magic = [0; 8];
    file.read_exact(&mut magic).ok()?;
    let name = path.file_name()?.to_string_lossy();
    let pages = if magic[..4] == *b"PK\x03\x04" {
        let mut package = ooxml::Package::open(path)?;
        if page == 0 && edge <= 512 {
            if let Some(image) = package.thumbnail(edge) {
                return Some((image, 1));
            }
        }
        package.pages(&ext, &name)?
    } else if magic == [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1] {
        binary::pages(path, &ext, &name)?
    } else {
        return None;
    };
    let item = pages.get(page as usize)?;
    render(item, edge, page as u32, pages.len() as u32).map(|p| (p, pages.len() as i32))
}

fn image_bytes(data: &[u8], edge: u32) -> Option<RgbaImage> {
    if data.len() > 8 << 20 {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 << 20);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    Some(if image.width().max(image.height()) > edge {
        image.thumbnail(edge, edge).into_rgba8()
    } else {
        image.into_rgba8()
    })
}

fn render(page: &Page, edge: u32, number: u32, count: u32) -> Option<RgbaImage> {
    let wide = |s: &str| {
        s.chars()
            .filter(|c| *c != '\0')
            .collect::<String>()
            .encode_utf16()
            .chain(Some(0))
            .collect::<Vec<_>>()
    };
    let title = wide(&page.title);
    let body = wide(&page.body);
    let mut bytes = vec![0; edge as usize * edge as usize * 4];
    let (mut width, mut height) = (0, 0);
    let ok = unsafe {
        imagei_office_draw(
            title.as_ptr(),
            body.as_ptr(),
            page.kind,
            edge,
            number,
            count,
            bytes.as_mut_ptr(),
            &mut width,
            &mut height,
        )
    };
    if ok == 0 || width == 0 || height == 0 || width.max(height) > edge {
        return None;
    }
    bytes.truncate(width as usize * height as usize * 4);
    RgbaImage::from_raw(width, height, bytes)
}

fn paginate(text: &str, title: &str, kind: u32) -> Vec<Page> {
    let columns = if kind == 1 { 56 } else { 62 };
    // Leave room for the CJK font's internal leading at every preview scale.
    let rows = if kind == 1 { 16 } else { 32 };
    let mut lines = Vec::new();
    let mut row = String::new();
    let mut width = 0;
    for ch in text.chars().take(MAX_TEXT) {
        if ch == '\0' {
            continue;
        }
        if ch == '\n' || ch == '\r' || ch == '\u{b}' || ch == '\u{c}' {
            if ch != '\r' {
                lines.push(std::mem::take(&mut row));
                width = 0;
            }
            continue;
        }
        let cost = if ch.is_ascii() { 1 } else { 2 };
        if width + cost > columns {
            lines.push(std::mem::take(&mut row));
            width = 0;
        }
        row.push(if ch.is_control() { ' ' } else { ch });
        width += cost;
    }
    if !row.is_empty() {
        lines.push(row);
    }
    lines
        .chunks(rows)
        .take(MAX_PAGES)
        .map(|lines| Page {
            title: title.into(),
            body: lines.join("\n"),
            kind,
        })
        .collect()
}
