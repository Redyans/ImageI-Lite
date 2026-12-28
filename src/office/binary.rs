use super::ooxml::{clean, table_pages, Table};
use super::*;
use std::collections::{BTreeMap, HashSet};

fn u16at(b: &[u8], p: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(p..p + 2)?.try_into().ok()?))
}
fn u32at(b: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(p..p + 4)?.try_into().ok()?))
}
fn utf16(b: &[u8]) -> String {
    String::from_utf16_lossy(
        &b.chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect::<Vec<_>>(),
    )
}
fn western(bytes: &[u8]) -> String {
    const EXTRA: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    bytes
        .iter()
        .map(|&b| {
            if (128..160).contains(&b) {
                EXTRA[(b - 128) as usize]
            } else {
                b as char
            }
        })
        .collect()
}
fn stream(file: &mut cfb::CompoundFile<File>, name: &str) -> Option<Vec<u8>> {
    let s = file.open_stream(name).ok()?;
    if s.len() > MAX_PART as u64 {
        return None;
    }
    let mut data = Vec::new();
    s.take(MAX_PART as u64 + 1).read_to_end(&mut data).ok()?;
    (data.len() <= MAX_PART).then_some(data)
}
pub(super) fn pages(path: &Path, ext: &str, name: &str) -> Option<Vec<Page>> {
    let mut file = cfb::CompoundFile::open(File::open(path).ok()?).ok()?;
    if file.exists("EncryptedPackage") || file.exists("EncryptionInfo") {
        return None;
    }
    let pages = match ext {
        "doc" | "dot" => {
            let word = stream(&mut file, "WordDocument")?;
            let flags = u16at(&word, 10)?;
            if flags & 0x8100 != 0 {
                return None;
            }
            let table = stream(
                &mut file,
                if flags & 0x200 != 0 {
                    "1Table"
                } else {
                    "0Table"
                },
            )?;
            paginate(&word_text(&word, &table)?, name, 0)
        }
        "xls" | "xlt" => {
            let data = stream(&mut file, "Workbook").or_else(|| stream(&mut file, "Book"))?;
            workbook(&data, name)?
        }
        "ppt" | "pps" | "pot" => {
            let current = stream(&mut file, "Current User")?;
            let data = stream(&mut file, "PowerPoint Document")?;
            presentation(&data, &current, name)?
        }
        _ => return None,
    };
    (!pages.is_empty()).then_some(pages)
}

fn word_text(word: &[u8], table: &[u8]) -> Option<String> {
    if u16at(word, 0)? != 0xa5ec {
        return None;
    }
    let csw = u16at(word, 32)? as usize;
    let lw = 34 + csw * 2;
    let cslw = u16at(word, lw)? as usize;
    if csw > 64 || cslw < 4 || cslw > 64 {
        return None;
    }
    let text_len = (u32at(word, lw + 2 + 12)? as usize).min(MAX_TEXT);
    let pairs = lw + 2 + cslw * 4;
    if u16at(word, pairs)? < 34 {
        return None;
    }
    let start = u32at(word, pairs + 2 + 33 * 8)? as usize;
    let length = u32at(word, pairs + 6 + 33 * 8)? as usize;
    let clx = table.get(start..start.checked_add(length)?)?;
    let mut i = 0;
    while clx.get(i) == Some(&1) {
        i = i.checked_add(3 + u16at(clx, i + 1)? as usize)?;
    }
    if clx.get(i) != Some(&2) {
        return None;
    }
    let len = u32at(clx, i + 1)? as usize;
    if len < 4 || (len - 4) % 12 != 0 {
        return None;
    }
    let plc = clx.get(i + 5..i + 5 + len)?;
    let pieces = (len - 4) / 12;
    if pieces > 65536 {
        return None;
    }
    let mut result = String::new();
    for index in 0..pieces {
        let cp = u32at(plc, index * 4)? as usize;
        if cp >= text_len {
            break;
        }
        let next = (u32at(plc, (index + 1) * 4)? as usize).min(text_len);
        let count = next.checked_sub(cp)?;
        let fc = u32at(plc, (pieces + 1) * 4 + index * 8 + 2)?;
        let compressed = fc & 0x40000000 != 0;
        let mut offset = (fc & 0x3fffffff) as usize;
        if compressed {
            offset /= 2;
        }
        let bytes = word
            .get(offset..offset.checked_add(count.checked_mul(if compressed { 1 } else { 2 })?)?)?;
        result.push_str(&if compressed {
            western(bytes)
        } else {
            utf16(bytes)
        });
    }
    // Field delimiters and table markers are formatting controls. Preserve
    // paragraph and cell boundaries while keeping extracted text readable.
    Some(
        result
            .chars()
            .map(|c| match c {
                '\r' | '\u{7}' | '\u{b}' | '\u{c}' => '\n',
                _ if c.is_control() && c != '\n' && c != '\t' => ' ',
                _ => c,
            })
            .collect(),
    )
}

struct Record<'a> {
    kind: u16,
    version: u16,
    body: &'a [u8],
}
fn record(data: &[u8], offset: usize) -> Option<(Record<'_>, usize)> {
    let length = u32at(data, offset + 4)? as usize;
    let end = offset.checked_add(8)?.checked_add(length)?;
    Some((
        Record {
            version: u16at(data, offset)?,
            kind: u16at(data, offset + 2)?,
            body: data.get(offset + 8..end)?,
        },
        end,
    ))
}
fn atom_text(data: &[u8], depth: u8, text: &mut String) -> Option<()> {
    if depth > 20 {
        return None;
    }
    let mut pos = 0;
    while pos < data.len() {
        let (r, next) = record(data, pos)?;
        pos = next;
        if r.kind == 4000 {
            text.push_str(&utf16(r.body));
            text.push('\n');
        } else if r.kind == 4008 {
            text.push_str(&western(r.body));
            text.push('\n');
        } else if r.version & 15 == 15 {
            atom_text(r.body, depth + 1, text)?;
        }
        if text.len() > MAX_TEXT {
            break;
        }
    }
    Some(())
}
fn presentation(data: &[u8], current: &[u8], name: &str) -> Option<Vec<Page>> {
    // Follow the current edit's persist directory so obsolete/deleted slides
    // from a fast-save history do not appear in the preview.
    if u16at(current, 2)? != 4086 || u32at(current, 12)? != 0xe391c05f {
        return None;
    }
    let mut edit = u32at(current, 16)? as usize;
    let mut seen = HashSet::new();
    let mut offsets = BTreeMap::new();
    let mut doc = None;
    for _ in 0..64 {
        if edit == 0 {
            break;
        }
        if !seen.insert(edit) {
            return None;
        }
        let (r, _) = record(data, edit)?;
        if r.kind != 4085 || r.body.len() > 28 {
            return None;
        } // encrypted edit records have extra fields
        doc = doc.or(Some(u32at(r.body, 16)?));
        let (directory, _) = record(data, u32at(r.body, 12)? as usize)?;
        if !matches!(directory.kind, 6001 | 6002) {
            return None;
        }
        let mut pos = 0;
        while pos < directory.body.len() {
            let header = u32at(directory.body, pos)?;
            pos += 4;
            let count = header >> 20;
            let first = header & 0xfffff;
            if count == 0 || offsets.len() > 25000 {
                return None;
            }
            for n in 0..count {
                offsets
                    .entry(first + n)
                    .or_insert(u32at(directory.body, pos)? as usize);
                pos += 4;
            }
        }
        edit = u32at(r.body, 8)? as usize;
    }
    let (document, _) = record(data, *offsets.get(&doc?)?)?;
    if document.kind != 1000 {
        return None;
    }
    let mut pages = Vec::new();
    let mut pos = 0;
    while pos < document.body.len() {
        let (list, next) = record(document.body, pos)?;
        pos = next;
        if list.kind != 4080 || list.version >> 4 != 0 {
            continue;
        }
        let mut cursor = 0;
        let mut slide = None;
        let mut text = String::new();
        let mut index = 0;
        let finish = |slide: Option<u32>,
                      text: &mut String,
                      index: usize,
                      pages: &mut Vec<Page>|
         -> Option<()> {
            let Some(id) = slide else { return Some(()) };
            if text.trim().is_empty() {
                let (r, _) = record(data, *offsets.get(&id)?)?;
                atom_text(r.body, 0, text)?;
            }
            let title = format!("{name} · 幻灯片 {index}");
            if text.trim().is_empty() {
                text.push_str("本页没有可提取的文字。图形和图片请用默认应用查看。");
            }
            pages.extend(paginate(text, &title, 1));
            text.clear();
            Some(())
        };
        while cursor < list.body.len() && pages.len() < MAX_PAGES {
            let (r, next) = record(list.body, cursor)?;
            cursor = next;
            if r.kind == 1011 {
                finish(slide, &mut text, index, &mut pages)?;
                slide = Some(u32at(r.body, 0)?);
                index += 1;
            } else if r.kind == 4000 {
                text.push_str(&utf16(r.body));
                text.push('\n');
            } else if r.kind == 4008 {
                text.push_str(&western(r.body));
                text.push('\n');
            }
            if text.len() > MAX_TEXT {
                return None;
            }
        }
        finish(slide, &mut text, index, &mut pages)?;
    }
    pages.truncate(MAX_PAGES);
    Some(pages)
}

fn records(data: &[u8], mut pos: usize) -> Option<Vec<(u16, &[u8])>> {
    let mut out = Vec::new();
    while pos < data.len() {
        let kind = u16at(data, pos)?;
        let len = u16at(data, pos + 2)? as usize;
        pos += 4;
        out.push((kind, data.get(pos..pos + len)?));
        pos += len;
        if kind == 0xA {
            break;
        }
        if out.len() > 100_000 {
            return None;
        }
    }
    Some(out)
}
struct Segments<'a> {
    parts: Vec<&'a [u8]>,
    part: usize,
    pos: usize,
}
impl Segments<'_> {
    fn boundary(&self) -> bool {
        self.parts
            .get(self.part)
            .is_some_and(|p| self.pos == p.len())
    }
    fn advance(&mut self) -> Option<()> {
        self.part += 1;
        self.pos = 0;
        self.parts.get(self.part)?;
        Some(())
    }
    fn byte(&mut self) -> Option<u8> {
        if self.boundary() {
            self.advance()?;
        }
        let b = *self.parts.get(self.part)?.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }
    fn word(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes([self.byte()?, self.byte()?]))
    }
    fn dword(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes([
            self.byte()?,
            self.byte()?,
            self.byte()?,
            self.byte()?,
        ]))
    }
    fn skip(&mut self, n: usize) -> Option<()> {
        for _ in 0..n {
            self.byte()?;
        }
        Some(())
    }
    fn string(&mut self) -> Option<String> {
        let len = self.word()? as usize;
        let flags = self.byte()?;
        let runs = if flags & 8 != 0 {
            self.word()? as usize
        } else {
            0
        };
        let extra = if flags & 4 != 0 {
            self.dword()? as usize
        } else {
            0
        };
        if extra > MAX_PART || len > 32767 {
            return None;
        }
        let mut wide = flags & 1 != 0;
        let mut chars = Vec::with_capacity(len);
        for _ in 0..len {
            if self.boundary() {
                self.advance()?;
                wide = self.byte()? & 1 != 0;
            }
            chars.push(if wide {
                self.word()?
            } else {
                self.byte()? as u16
            });
        }
        self.skip(runs * 4 + extra)?;
        Some(String::from_utf16_lossy(&chars))
    }
}
fn workbook(data: &[u8], name: &str) -> Option<Vec<Page>> {
    let global = records(data, 0)?;
    let mut strings = Vec::new();
    let mut sheets = Vec::new();
    for (index, (kind, b)) in global.iter().enumerate() {
        match *kind {
            0x2f => return None,
            0x85 => {
                let offset = u32at(b, 0)? as usize;
                let len = *b.get(6)? as usize;
                let wide = b.get(7)? & 1 != 0;
                let text = b.get(8..8 + len * if wide { 2 } else { 1 })?;
                sheets.push((offset, if wide { utf16(text) } else { western(text) }));
            }
            0xfc => {
                let count = u32at(b, 4)? as usize;
                if count > 50_000 {
                    return None;
                }
                let mut parts = vec![b.get(8..)?];
                for (id, part) in &global[index + 1..] {
                    if *id != 0x3c {
                        break;
                    }
                    parts.push(*part);
                }
                let mut source = Segments {
                    parts,
                    part: 0,
                    pos: 0,
                };
                let mut bytes = 0;
                for _ in 0..count {
                    let s = source.string()?;
                    bytes += s.len();
                    if bytes > 4 << 20 {
                        return None;
                    }
                    strings.push(s);
                }
            }
            _ => {}
        }
    }
    let mut pages = Vec::new();
    for (offset, label) in sheets.into_iter().take(MAX_PAGES) {
        let list = records(data, offset)?;
        let mut table = Table::new();
        let mut pending = None;
        let mut cells = 0;
        for (kind, b) in list {
            if kind == 0x207 {
                if let Some((r, c)) = pending.take() {
                    let mut s = Segments {
                        parts: vec![b],
                        part: 0,
                        pos: 0,
                    };
                    table.entry(r).or_default().insert(c, clean(&s.string()?));
                    cells += 1;
                }
                continue;
            }
            if !matches!(kind, 0xfd | 0x203 | 0x27e | 0x205 | 0x204 | 6 | 0xbd) {
                continue;
            }
            let r = u16at(b, 0)? as u32 + 1;
            let c = u16at(b, 2)?;
            if kind == 0xbd {
                let end = u16at(b, b.len().checked_sub(2)?)?;
                if end < c || end - c > 255 {
                    return None;
                }
                for n in 0..=end - c {
                    let value = rk(u32at(b, 6 + n as usize * 6)?);
                    table.entry(r).or_default().insert(c + n, value);
                    cells += 1;
                }
                if cells > 20_000 {
                    break;
                }
                continue;
            }
            let value = match kind {
                0xfd => strings.get(u32at(b, 6)? as usize)?.clone(),
                0x27e => rk(u32at(b, 6)?),
                0x205 => {
                    if *b.get(7)? != 0 {
                        format!("错误 {}", b[6])
                    } else {
                        if b[6] == 0 { "FALSE" } else { "TRUE" }.into()
                    }
                }
                0x204 => {
                    let mut s = Segments {
                        parts: vec![b.get(6..)?],
                        part: 0,
                        pos: 0,
                    };
                    s.string()?
                }
                6 if u16at(b, 12)? == 0xffff => match b.get(6)? {
                    0 => {
                        pending = Some((r, c));
                        continue;
                    }
                    1 => if b[8] == 0 { "FALSE" } else { "TRUE" }.into(),
                    2 => format!("错误 {}", b[8]),
                    _ => String::new(),
                },
                _ => f64::from_le_bytes(b.get(6..14)?.try_into().ok()?).to_string(),
            };
            table.entry(r).or_default().insert(c, clean(&value));
            cells += 1;
            if cells > 20_000 {
                break;
            }
        }
        pages.extend(table_pages(table, &format!("{name} · {label}")));
        if pages.len() >= MAX_PAGES {
            pages.truncate(MAX_PAGES);
            break;
        }
    }
    Some(pages)
}
fn rk(n: u32) -> String {
    let v = if n & 2 != 0 {
        ((n as i32) >> 2) as f64
    } else {
        f64::from_bits(((n & !3) as u64) << 32)
    };
    (if n & 1 != 0 { v / 100. } else { v }).to_string()
}
