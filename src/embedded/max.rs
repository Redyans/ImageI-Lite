//! 3ds Max .max files use OLE compound storage. Read only the
//! SummaryInformation property stream, including its MiniFAT variant.
use super::*;
use std::collections::HashSet;

struct Compound<'a> {
    file: &'a mut File,
    sector: usize,
    fat: Vec<usize>,
    cached: Option<(usize, Vec<u8>)>,
    remaining: usize,
}

impl Compound<'_> {
    fn sector(&mut self, id: usize) -> Option<Vec<u8>> {
        if id >= 0xffff_fffa {
            return None;
        }
        self.remaining = self.remaining.checked_sub(self.sector)?;
        self.file
            .seek(SeekFrom::Start(((1 + id) * self.sector) as u64))
            .ok()?;
        bytes(&mut self.file, self.sector)
    }
    fn next(&mut self, id: usize) -> Option<usize> {
        let per = self.sector / 4;
        let fat_id = *self.fat.get(id / per)?;
        if self.cached.as_ref().map(|(i, _)| *i) != Some(fat_id) {
            self.cached = Some((fat_id, self.sector(fat_id)?));
        }
        le(&self.cached.as_ref()?.1, 4 * (id % per))
    }
    fn stream(&mut self, mut id: usize, len: usize) -> Option<Vec<u8>> {
        if len > MAX_PAYLOAD {
            return None;
        }
        let mut data = Vec::with_capacity(len);
        let mut seen = HashSet::new();
        while data.len() < len {
            if !seen.insert(id) {
                return None;
            }
            let sec = self.sector(id)?;
            data.extend_from_slice(&sec[..(len - data.len()).min(sec.len())]);
            if data.len() < len {
                id = self.next(id)?;
            }
        }
        Some(data)
    }

    fn summary(&mut self, header: &[u8]) -> Option<Vec<u8>> {
        let mut dir = le(header, 48)?;
        let mut root = None;
        let mut visited = HashSet::new();
        for _ in 0..128 {
            if !visited.insert(dir) {
                return None;
            }
            for entry in self.sector(dir)?.chunks_exact(128) {
                let start = le(entry, 116)?;
                let len = le(entry, 120)?;
                if entry[66] == 5 {
                    root = Some((start, len));
                    continue;
                }
                let name = "\u{5}SummaryInformation\0";
                if entry[66] != 2
                    || u16::from_le_bytes([entry[64], entry[65]]) as usize != 2 * name.len()
                    || !entry[..name.len() * 2]
                        .chunks_exact(2)
                        .map(|p| u16::from_le_bytes([p[0], p[1]]))
                        .eq(name.encode_utf16())
                {
                    continue;
                }
                if len >= 4096 {
                    return self.stream(start, len);
                }
                let (root_id, root_len) = root?;
                let table = self.stream(le(header, 60)?, le(header, 64)? * self.sector)?;
                let mini = self.stream(root_id, root_len)?;
                let mut out = Vec::with_capacity(len);
                let mut part = start;
                while out.len() < len {
                    let pos = part * 64;
                    out.extend_from_slice(mini.get(pos..pos + (len - out.len()).min(64))?);
                    part = le(&table, part * 4)?;
                }
                return Some(out);
            }
            dir = self.next(dir)?;
        }
        None
    }
}

pub(super) fn preview(f: &mut File, edge: u32) -> Preview {
    let header = bytes(&mut *f, 512)?;
    if !header.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1")
        || !matches!(header[30], 9 | 12)
        || header[31] != 0
        || header[32] != 6
        || le(&header, 56)? != 4096
    {
        return None;
    }
    let mut storage = Compound {
        file: f,
        sector: 1 << header[30],
        fat: vec![],
        cached: None,
        remaining: 16 * MIB,
    };
    let count = le(&header, 44)?;
    if count == 0 || count > 131072 {
        return None;
    }
    for i in 0..count.min(109) {
        storage.fat.push(le(&header, 76 + i * 4)?);
    }
    let mut link = le(&header, 68)?;
    let mut visited = HashSet::new();
    while storage.fat.len() < count {
        if !visited.insert(link) {
            return None;
        }
        let table = storage.sector(link)?;
        for i in 0..(storage.sector / 4 - 1).min(count - storage.fat.len()) {
            storage.fat.push(le(&table, i * 4)?);
        }
        link = le(&table, storage.sector - 4)?;
    }
    thumbnail(&storage.summary(&header)?, edge)
}

fn thumbnail(data: &[u8], edge: u32) -> Preview {
    if !data.starts_with(b"\xfe\xff") || le(data, 24)? == 0 {
        return None;
    }
    let start = le(data, 44)?;
    let section = data.get(start..start + le(data, start)?)?;
    let count = le(section, 4)?;
    if count > 4096 {
        return None;
    }
    for i in 0..count {
        // PIDSI_THUMBNAIL = 17, VT_CF = 71, Windows clipboard, CF_DIB = 8
        if le(section, 8 + 8 * i)? != 17 {
            continue;
        }
        let prop = section.get(le(section, 12 + 8 * i)?..)?;
        if le(prop, 0)? != 71 || le(prop, 8)? != 0xffff_ffff {
            return None;
        }
        let payload = prop.get(16..8 + le(prop, 4)?)?;
        if let Some(img) = decode(payload, edge) {
            return Some(img);
        }
        if !matches!(le(prop, 12)?, 8 | 17) {
            return None;
        }
        return decoded(
            image::codecs::bmp::BmpDecoder::new_without_file_header(Cursor::new(payload)).ok()?,
            edge,
        );
    }
    None
}
