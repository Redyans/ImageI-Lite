use super::*;
use quick_xml::{
    events::{BytesStart, Event},
    Reader,
};
use std::collections::{BTreeMap, BTreeSet};
use zip::ZipArchive;

pub(super) struct Package {
    zip: ZipArchive<File>,
    remaining: usize,
}
impl Package {
    pub fn open(path: &Path) -> Option<Self> {
        let zip = ZipArchive::new(File::open(path).ok()?).ok()?;
        if zip.len() > 25_000 {
            return None;
        }
        Some(Self {
            zip,
            remaining: 48 << 20,
        })
    }
    fn part(&mut self, name: &str) -> Option<Vec<u8>> {
        let file = self.zip.by_name(name).ok()?;
        if file.size() > MAX_PART as u64 || file.is_dir() {
            return None;
        }
        let size = usize::try_from(file.size()).ok()?;
        self.remaining = self.remaining.checked_sub(size)?;
        let mut bytes = Vec::with_capacity(size);
        file.take(size as u64 + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() == size).then_some(bytes)
    }
    fn xml(&mut self, name: &str) -> Option<String> {
        let data = self.part(name)?;
        let text = if data.starts_with(&[0xff, 0xfe]) {
            let chars: Vec<u16> = data[2..]
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect();
            String::from_utf16(&chars).ok()?
        } else {
            String::from_utf8(data).ok()?
        };
        if text.contains("<!DOCTYPE") || text.contains("<!ENTITY") {
            return None;
        }
        Some(text)
    }
    pub fn thumbnail(&mut self, edge: u32) -> Option<RgbaImage> {
        for name in [
            "docProps/thumbnail.png",
            "docProps/thumbnail.jpeg",
            "docProps/thumbnail.jpg",
        ] {
            if let Some(data) = self.part(name) {
                if let Some(image) = image_bytes(&data, edge) {
                    return Some(image);
                }
            }
        }
        None
    }
    pub fn pages(&mut self, ext: &str, name: &str) -> Option<Vec<Page>> {
        let pages = match ext {
            "docx" | "docm" | "dotx" | "dotm" => {
                let xml = self.xml("word/document.xml")?;
                let text = paragraphs(&xml)?;
                paginate(
                    if text.trim().is_empty() {
                        "此文档没有可提取的正文文字。图片和复杂排版请用默认应用查看。"
                    } else {
                        &text
                    },
                    name,
                    0,
                )
            }
            "pptx" | "pptm" | "ppsx" | "ppsm" | "potx" | "potm" => self.slides(name)?,
            "xlsx" | "xlsm" | "xltx" | "xltm" => self.sheets(name)?,
            _ => return None,
        };
        (!pages.is_empty()).then_some(pages)
    }
    fn relationships(&mut self, part: &str, base: &str) -> Option<BTreeMap<String, String>> {
        let xml = self.xml(part)?;
        let mut reader = Reader::from_str(&xml);
        let mut result = BTreeMap::new();
        loop {
            match reader.read_event().ok()? {
                Event::Start(ref e) | Event::Empty(ref e)
                    if e.local_name().as_ref() == b"Relationship" =>
                {
                    let a = attrs(e, &reader)?;
                    if a.get("TargetMode")
                        .is_some_and(|s| s.eq_ignore_ascii_case("external"))
                    {
                        continue;
                    }
                    if let (Some(id), Some(target)) = (a.get("Id"), a.get("Target")) {
                        if let Some(path) = member(base, target) {
                            result.insert(id.clone(), path);
                        }
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }
        Some(result)
    }
    fn slides(&mut self, name: &str) -> Option<Vec<Page>> {
        let xml = self.xml("ppt/presentation.xml")?;
        let rels = self.relationships("ppt/_rels/presentation.xml.rels", "ppt")?;
        let mut reader = Reader::from_str(&xml);
        let mut order = Vec::new();
        loop {
            match reader.read_event().ok()? {
                Event::Start(ref e) | Event::Empty(ref e)
                    if e.local_name().as_ref() == b"sldId" =>
                {
                    // The numerical unprefixed id is distinct from r:id.
                    for a in e.attributes().with_checks(false) {
                        let a = a.ok()?;
                        if a.key.as_ref().ends_with(b":id") {
                            order.push(
                                a.decode_and_unescape_value(reader.decoder())
                                    .ok()?
                                    .into_owned(),
                            );
                        }
                    }
                }
                Event::Eof => break,
                _ => {}
            }
            if order.len() >= MAX_PAGES {
                break;
            }
        }
        let mut pages = Vec::new();
        for (index, id) in order.iter().enumerate() {
            let Some(path) = rels.get(id) else { continue };
            let Some(xml) = self.xml(path) else { continue };
            let text = paragraphs(&xml)?;
            let title = format!("{name} · 幻灯片 {}", index + 1);
            let text = if text.trim().is_empty() {
                "本页没有可提取的文字。图形、图片和动画请用默认应用查看。"
            } else {
                &text
            };
            pages.extend(paginate(text, &title, 1));
            if pages.len() >= MAX_PAGES {
                pages.truncate(MAX_PAGES);
                break;
            }
        }
        Some(pages)
    }
    fn sheets(&mut self, name: &str) -> Option<Vec<Page>> {
        let workbook = self.xml("xl/workbook.xml")?;
        let rels = self.relationships("xl/_rels/workbook.xml.rels", "xl")?;
        let strings = match self.xml("xl/sharedStrings.xml") {
            Some(xml) => shared_strings(&xml)?,
            None => Vec::new(),
        };
        let mut sheets = Vec::new();
        let mut reader = Reader::from_str(&workbook);
        loop {
            match reader.read_event().ok()? {
                Event::Start(ref e) | Event::Empty(ref e)
                    if e.local_name().as_ref() == b"sheet" =>
                {
                    let a = attrs(e, &reader)?;
                    if let (Some(id), Some(label)) = (a.get("id"), a.get("name")) {
                        sheets.push((id.clone(), label.clone()));
                    }
                }
                Event::Eof => break,
                _ => {}
            }
            if sheets.len() >= MAX_PAGES {
                break;
            }
        }
        let mut pages = Vec::new();
        for (id, label) in sheets {
            let Some(path) = rels.get(&id) else { continue };
            let Some(xml) = self.xml(path) else { continue };
            let table = worksheet(&xml, &strings)?;
            let title = format!("{name} · {label}");
            pages.extend(table_pages(table, &title));
            if pages.len() >= MAX_PAGES {
                pages.truncate(MAX_PAGES);
                break;
            }
        }
        Some(pages)
    }
}

fn member(base: &str, target: &str) -> Option<String> {
    if target.contains([':', '\\', '\0', '?', '#']) {
        return None;
    }
    let path = if target.starts_with('/') {
        target.trim_start_matches('/').to_owned()
    } else {
        format!("{base}/{target}")
    };
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            ".." => {
                parts.pop()?;
            }
            "." | "" => {}
            name => parts.push(name),
        }
    }
    Some(parts.join("/"))
}

fn attrs(e: &BytesStart<'_>, reader: &Reader<&[u8]>) -> Option<BTreeMap<String, String>> {
    e.attributes()
        .map(|a| {
            let a = a.ok()?;
            let name = String::from_utf8(a.key.local_name().as_ref().to_vec()).ok()?;
            Some((
                name,
                a.decode_and_unescape_value(reader.decoder())
                    .ok()?
                    .into_owned(),
            ))
        })
        .collect()
}

pub(super) fn paragraphs(xml: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    let mut text = String::new();
    let mut inside = false;
    loop {
        match reader.read_event().ok()? {
            Event::Start(ref e) if e.local_name().as_ref() == b"t" => inside = true,
            Event::End(ref e) if e.local_name().as_ref() == b"t" => inside = false,
            Event::Text(e) if inside => text.push_str(&e.unescape().ok()?),
            Event::End(ref e) if matches!(e.local_name().as_ref(), b"p" | b"tr") => text.push('\n'),
            Event::Empty(ref e) if matches!(e.local_name().as_ref(), b"br" | b"cr") => {
                text.push('\n')
            }
            Event::Empty(ref e) if e.local_name().as_ref() == b"tab" => text.push('\t'),
            Event::Eof => break,
            _ => {}
        }
        if text.len() > MAX_TEXT {
            break;
        }
    }
    Some(text)
}

fn shared_strings(xml: &str) -> Option<Vec<String>> {
    let mut reader = Reader::from_str(xml);
    let mut result = Vec::new();
    let mut row = String::new();
    let mut inside = false;
    let mut total = 0;
    loop {
        match reader.read_event().ok()? {
            Event::Start(ref e) if e.local_name().as_ref() == b"si" => row.clear(),
            Event::Start(ref e) if e.local_name().as_ref() == b"t" => inside = true,
            Event::End(ref e) if e.local_name().as_ref() == b"t" => inside = false,
            Event::Text(e) if inside => row.push_str(&e.unescape().ok()?),
            Event::End(ref e) if e.local_name().as_ref() == b"si" => {
                total += row.len();
                result.push(std::mem::take(&mut row));
                if result.len() > 50_000 || total > 4 << 20 {
                    return None;
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Some(result)
}

pub(super) type Table = BTreeMap<u32, BTreeMap<u16, String>>;
fn cell_ref(s: &str) -> Option<(u32, u16)> {
    let split = s.find(|c: char| c.is_ascii_digit())?;
    let mut col = 0u32;
    for c in s[..split].bytes() {
        if !c.is_ascii_uppercase() {
            return None;
        }
        col = col.checked_mul(26)?.checked_add((c - b'A' + 1) as u32)?;
    }
    let row = s[split..].parse().ok()?;
    if col == 0 || col > 16384 || row == 0 || row > 1_048_576 {
        return None;
    }
    Some((row, col as u16 - 1))
}
fn worksheet(xml: &str, strings: &[String]) -> Option<Table> {
    let mut reader = Reader::from_str(xml);
    let mut table = Table::new();
    let (mut reference, mut kind, mut value, mut formula) =
        (None, String::new(), String::new(), String::new());
    let mut capture = 0;
    let mut cells = 0;
    loop {
        match reader.read_event().ok()? {
            Event::Start(ref e) if e.local_name().as_ref() == b"c" => {
                let a = attrs(e, &reader)?;
                reference = a.get("r").and_then(|s| cell_ref(s));
                kind = a.get("t").cloned().unwrap_or_default();
                value.clear();
                formula.clear();
            }
            Event::Start(ref e) if matches!(e.local_name().as_ref(), b"v" | b"t" | b"f") => {
                capture = if e.local_name().as_ref() == b"f" {
                    2
                } else {
                    1
                }
            }
            Event::End(ref e) if matches!(e.local_name().as_ref(), b"v" | b"t" | b"f") => {
                capture = 0
            }
            Event::Text(e) if capture != 0 => {
                let text = e.unescape().ok()?;
                if capture == 1 {
                    value.push_str(&text)
                } else {
                    formula.push_str(&text)
                }
            }
            Event::End(ref e) if e.local_name().as_ref() == b"c" => {
                if let Some((r, c)) = reference.take() {
                    let text = match kind.as_str() {
                        "s" => strings
                            .get(value.parse::<usize>().ok()?)
                            .cloned()
                            .unwrap_or_default(),
                        "b" => {
                            if value == "1" {
                                "TRUE".into()
                            } else {
                                "FALSE".into()
                            }
                        }
                        _ if value.is_empty() && !formula.is_empty() => format!("={formula}"),
                        _ => value.clone(),
                    };
                    if !text.is_empty() {
                        table.entry(r).or_default().insert(c, clean(&text));
                        cells += 1;
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        if cells >= 20_000 {
            break;
        }
    }
    Some(table)
}
pub(super) fn clean(s: &str) -> String {
    s.chars()
        .take(128)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}
fn column(mut col: u16) -> String {
    let mut chars = Vec::new();
    col += 1;
    while col > 0 {
        chars.push((b'A' + ((col - 1) % 26) as u8) as char);
        col = (col - 1) / 26;
    }
    chars.into_iter().rev().collect()
}
pub(super) fn table_pages(table: Table, title: &str) -> Vec<Page> {
    let groups: BTreeSet<_> = table
        .values()
        .flat_map(|row| row.keys().map(|c| c / 8))
        .collect();
    let rows: Vec<_> = table.iter().collect();
    let mut pages = Vec::new();
    for group in groups {
        for chunk in rows.chunks(24) {
            if !chunk
                .iter()
                .any(|(_, row)| row.keys().any(|c| c / 8 == group))
            {
                continue;
            }
            let start = group * 8;
            let end = (start + 8).min(16384);
            let mut lines = vec![format!(
                "行\t{}",
                (start..end).map(column).collect::<Vec<_>>().join("\t")
            )];
            for (index, row) in chunk {
                lines.push(format!(
                    "{index}\t{}",
                    (start..end)
                        .map(|c| row.get(&c).map(String::as_str).unwrap_or(""))
                        .collect::<Vec<_>>()
                        .join("\t")
                ));
            }
            pages.push(Page {
                title: title.into(),
                body: lines.join("\n"),
                kind: 2,
            });
            if pages.len() == MAX_PAGES {
                return pages;
            }
        }
    }
    if pages.is_empty() {
        pages = paginate("此工作表没有可显示的单元格值。", title, 1);
    }
    pages
}
