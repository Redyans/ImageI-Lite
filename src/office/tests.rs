use super::*;
use std::{io::Write, path::PathBuf};

struct Fixture(PathBuf);
impl Fixture {
    fn export(&self, image: Option<&RgbaImage>) {
        if let Some(directory) = std::env::var_os("IMAGEI_OFFICE_FIXTURES") {
            let directory = PathBuf::from(directory);
            std::fs::create_dir_all(&directory).unwrap();
            let extension = self.0.extension().unwrap().to_string_lossy();
            let target = directory.join(format!("Office 样本.{extension}"));
            std::fs::copy(&self.0, &target).unwrap();
            if let Some(image) = image {
                image.save(target.with_added_extension("png")).unwrap();
            }
        }
    }
    fn new(ext: &str) -> Self {
        Self(std::env::temp_dir().join(format!(
            "Office 预览-{}-{:?}.{ext}",
            std::process::id(),
            std::thread::current().id()
        )))
    }
    fn zip(&self, parts: &[(&str, Vec<u8>)]) {
        let mut archive = zip::ZipWriter::new(File::create(&self.0).unwrap());
        for (name, data) in parts {
            archive
                .start_file(
                    *name,
                    zip::write::SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated),
                )
                .unwrap();
            archive.write_all(data).unwrap();
        }
        archive.finish().unwrap();
    }
    fn compound(&self, parts: &[(&str, Vec<u8>)]) {
        let handle = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&self.0)
            .unwrap();
        let mut file = cfb::CompoundFile::create(handle).unwrap();
        for (name, data) in parts {
            file.create_stream(*name).unwrap().write_all(data).unwrap();
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn b(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}
fn u16set(out: &mut [u8], i: usize, n: u16) {
    out[i..i + 2].copy_from_slice(&n.to_le_bytes());
}
fn u32set(out: &mut [u8], i: usize, n: u32) {
    out[i..i + 4].copy_from_slice(&n.to_le_bytes());
}
fn sample_png() -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(120, 60, image::Rgba([255, 0, 0, 255]))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

#[test]
fn docx_reads_pagination_xml_entities_and_embedded_cover() {
    let f = Fixture::new("docx");
    let body = (0..100)
        .map(|i| format!("<w:p><w:r><w:t>段落 {i} &amp; 中文</w:t></w:r></w:p>"))
        .collect::<String>();
    f.zip(&[
        (
            "word/document.xml",
            b(&format!(
                "<w:document xmlns:w='urn:w'><w:body>{body}</w:body></w:document>"
            )),
        ),
        ("docProps/thumbnail.png", sample_png()),
    ]);
    let cover = preview(&f.0, 256, 0).unwrap();
    assert_eq!(cover.0.dimensions(), (120, 60));
    assert_eq!(cover.0[(2, 2)][0], 255);
    let mut package = ooxml::Package::open(&f.0).unwrap();
    let pages = package.pages("docx", "示例").unwrap();
    assert_eq!(pages.len(), 4);
    assert!(pages[0].body.contains("段落 0 & 中文"));
    assert!(pages[3].body.contains("段落 99"));
    let (render, count) = preview(&f.0, 1024, 3).unwrap();
    assert_eq!((render.width(), render.height(), count), (768, 1024, 4));
    assert!(render
        .pixels()
        .any(|p| p[0] < 100 && p[1] < 100 && p[2] < 100));
    f.export(Some(&preview(&f.0, 1024, 0).unwrap().0));
    assert!(preview(&f.0, 1024, 4).is_none());
    assert!(preview(&f.0, 2560, -1).is_none());
}

#[test]
fn pptx_follows_relationship_order_and_ignores_external_content() {
    let f = Fixture::new("pptx");
    f.zip(&[
        ("ppt/presentation.xml",b("<p:presentation xmlns:p='urn:p' xmlns:r='urn:r'><p:sldIdLst><p:sldId id='256' r:id='r2'/><p:sldId id='257' r:id='r1'/></p:sldIdLst></p:presentation>")),
        ("ppt/_rels/presentation.xml.rels",b("<Relationships><Relationship Id='r1' Target='slides/slide1.xml'/><Relationship Id='r2' Target='slides/slide2.xml'/><Relationship Id='bad' TargetMode='External' Target='https://invalid.example/path'/></Relationships>")),
        ("ppt/slides/slide1.xml",b("<p:sld xmlns:p='urn:p' xmlns:a='urn:a'><a:p><a:r><a:t>First</a:t></a:r></a:p></p:sld>")),
        ("ppt/slides/slide2.xml",b("<p:sld xmlns:p='urn:p' xmlns:a='urn:a'><a:p><a:r><a:t>第二张</a:t></a:r></a:p></p:sld>")),
    ]);
    let mut package = ooxml::Package::open(&f.0).unwrap();
    let pages = package.pages("pptx", "演示文稿").unwrap();
    assert_eq!(pages.len(), 2);
    assert!(pages[0].body.contains("第二张"));
    assert!(pages[1].body.contains("First"));
    let (img, n) = preview(&f.0, 1000, 1).unwrap();
    assert_eq!((img.width(), img.height(), n), (1000, 625, 2));
    f.export(Some(&img));
}

#[test]
fn xlsx_preserves_coordinates_strings_and_cached_values() {
    let f = Fixture::new("xlsx");
    f.zip(&[
        ("xl/workbook.xml",b("<workbook xmlns:r='urn:r'><sheets><sheet name='统计' sheetId='1' r:id='s1'/></sheets></workbook>")),
        ("xl/_rels/workbook.xml.rels",b("<Relationships><Relationship Id='s1' Target='worksheets/sheet1.xml'/></Relationships>")),
        ("xl/sharedStrings.xml",b("<sst><si><t>名称</t></si><si><r><t>中文</t></r><r><t>内容</t></r></si></sst>")),
        ("xl/worksheets/sheet1.xml",b("<worksheet><sheetData><row r='1'><c r='A1' t='s'><v>0</v></c><c r='B1'><v>12.5</v></c></row><row r='100'><c r='A100' t='s'><v>1</v></c><c r='B100'><f>SUM(B1)</f><v>12.5</v></c><c r='J100' t='inlineStr'><is><t>后面一列</t></is></c></row></sheetData></worksheet>")),
    ]);
    let mut package = ooxml::Package::open(&f.0).unwrap();
    let pages = package.pages("xlsx", "工作簿").unwrap();
    assert_eq!(pages.len(), 2);
    assert!(pages[0].body.contains("100\t中文内容\t12.5"));
    assert!(pages[1].body.contains("后面一列"));
    assert!(pages[1].body.starts_with("行\tI\tJ"));
    assert_eq!(preview(&f.0, 512, 0).unwrap().1, 2);
    f.export(Some(&preview(&f.0, 1280, 0).unwrap().0));
}

#[test]
fn doc_reads_current_piece_table_instead_of_stale_data() {
    let f = Fixture::new("doc");
    let text = "测试内容\r第二行";
    let wide: Vec<_> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut word = vec![0; 1024 + wide.len()];
    u16set(&mut word, 0, 0xa5ec);
    u16set(&mut word, 32, 14);
    u16set(&mut word, 62, 22);
    u32set(&mut word, 76, text.encode_utf16().count() as u32);
    u16set(&mut word, 152, 34);
    u32set(&mut word, 418, 0);
    u32set(&mut word, 422, 21);
    word[1024..].copy_from_slice(&wide);
    let mut table = vec![0; 21];
    table[0] = 2;
    u32set(&mut table, 1, 16);
    u32set(&mut table, 9, text.encode_utf16().count() as u32);
    u32set(&mut table, 15, 1024);
    f.compound(&[("WordDocument", word), ("0Table", table)]);
    let pages = binary::pages(&f.0, "doc", "旧文档").unwrap();
    assert!(pages[0].body.contains("测试内容\n第二行"));
    assert!(preview(&f.0, 512, 0).is_some());
    f.export(None);
}

fn biff(kind: u16, body: &[u8]) -> Vec<u8> {
    let mut out = kind.to_le_bytes().to_vec();
    out.extend((body.len() as u16).to_le_bytes());
    out.extend(body);
    out
}
#[test]
fn xls_reads_biff_values_and_rejects_encrypted_files() {
    let f = Fixture::new("xls");
    let mut bound = vec![0; 8];
    bound[6] = 4;
    bound.extend(b"Data");
    let mut stream = biff(0x809, &[0, 6]);
    let bound_at = stream.len();
    stream.extend(biff(0x85, &bound));
    stream.extend(biff(0xa, &[]));
    let offset = stream.len() as u32;
    u32set(&mut stream, bound_at + 4, offset);
    stream.extend(biff(0x809, &[0, 6]));
    let mut cell = vec![0; 6];
    cell.extend(45.25f64.to_le_bytes());
    stream.extend(biff(0x203, &cell));
    stream.extend(biff(0xa, &[]));
    f.compound(&[("Workbook", stream)]);
    let pages = binary::pages(&f.0, "xls", "旧工作簿").unwrap();
    assert!(pages[0].body.contains("1\t45.25"));
    assert!(preview(&f.0, 512, 0).is_some());
    f.export(None);
    let g = Fixture::new("xlsm");
    g.compound(&[("EncryptedPackage", vec![0; 64])]);
    assert!(preview(&g.0, 512, 0).is_none());
}

#[test]
fn office_rejects_bad_packages_and_bounded_zip_members() {
    let f = Fixture::new("docx");
    f.zip(&[(
        "word/document.xml",
        b("<!DOCTYPE root [<!ENTITY x SYSTEM 'file:///secret'>]><w:t>&x;</w:t>"),
    )]);
    assert!(preview(&f.0, 512, 0).is_none());
    f.zip(&[("word/document.xml", vec![b' '; MAX_PART + 1])]);
    assert!(preview(&f.0, 512, 0).is_none());
    std::fs::write(&f.0, b"not an office file").unwrap();
    assert!(preview(&f.0, 512, 0).is_none());
}

fn ppt_record(kind: u16, version: u16, body: &[u8]) -> Vec<u8> {
    let mut out = version.to_le_bytes().to_vec();
    out.extend(kind.to_le_bytes());
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}
#[test]
fn ppt_reads_current_slide_order_and_rejects_edit_cycles() {
    let f = Fixture::new("ppt");
    let mut data = vec![0; 8];
    let mut offsets = Vec::new();
    for text in ["第一张", "第二张", "已删除"] {
        offsets.push(data.len() as u32);
        let text: Vec<_> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        data.extend(ppt_record(1006, 15, &ppt_record(4000, 0, &text)));
    }
    let mut slides = Vec::new();
    for id in [3, 2] {
        let mut persist = vec![0; 16];
        u32set(&mut persist, 0, id);
        slides.extend(ppt_record(1011, 0, &persist));
    }
    let document = data.len() as u32;
    data.extend(ppt_record(1000, 15, &ppt_record(4080, 15, &slides)));
    let directory = data.len() as u32;
    let mut entries = vec![0; 16];
    u32set(&mut entries, 0, (3 << 20) | 1);
    u32set(&mut entries, 4, document);
    u32set(&mut entries, 8, offsets[0]);
    u32set(&mut entries, 12, offsets[1]);
    data.extend(ppt_record(6002, 0, &entries));
    let edit = data.len() as u32;
    let mut user = vec![0; 28];
    u32set(&mut user, 12, directory);
    u32set(&mut user, 16, 1);
    data.extend(ppt_record(4085, 0, &user));
    let mut current = vec![0; 20];
    u32set(&mut current, 4, 0xe391c05f);
    u32set(&mut current, 8, edit);
    let current = ppt_record(4086, 0, &current);
    f.compound(&[
        ("PowerPoint Document", data.clone()),
        ("Current User", current.clone()),
    ]);
    let pages = binary::pages(&f.0, "ppt", "演示文稿").unwrap();
    assert_eq!(pages.len(), 2);
    assert!(pages[0].body.contains("第二张"));
    assert!(pages[1].body.contains("第一张"));
    assert!(pages.iter().all(|p| !p.body.contains("已删除")));
    assert!(preview(&f.0, 512, 1).is_some());
    f.export(None);
    u32set(&mut data, edit as usize + 16, edit);
    f.compound(&[("PowerPoint Document", data), ("Current User", current)]);
    assert!(preview(&f.0, 512, 0).is_none());
}

#[test]
fn xls_shared_strings_cross_continuation_and_encoding_boundaries() {
    let f = Fixture::new("xls");
    let mut sst = vec![0; 8];
    u32set(&mut sst, 0, 1);
    u32set(&mut sst, 4, 1);
    sst.extend(4u16.to_le_bytes());
    sst.extend([0, b'A', b'B']);
    let mut continuation = vec![1];
    continuation.extend("中文".encode_utf16().flat_map(u16::to_le_bytes));
    let mut data = biff(0x809, &[0, 6]);
    data.extend(biff(0xfc, &sst));
    data.extend(biff(0x3c, &continuation));
    let mut bound = vec![0; 8];
    bound[6] = 4;
    bound.extend(b"Data");
    let bound_at = data.len();
    data.extend(biff(0x85, &bound));
    data.extend(biff(0xa, &[]));
    let offset = data.len() as u32;
    u32set(&mut data, bound_at + 4, offset);
    data.extend(biff(0x809, &[0, 6]));
    data.extend(biff(0xfd, &[0; 10]));
    data.extend(biff(0xa, &[]));
    f.compound(&[("Workbook", data)]);
    let pages = binary::pages(&f.0, "xls", "测试").unwrap();
    assert!(pages[0].body.contains("AB中文"));
}
