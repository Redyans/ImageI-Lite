//! Image decoding, folder scans and pixel conversion never run on the UI thread.
use super::{is_supported, ChannelMode};
use egui::{Color32, ColorImage, Context};
use image::{DynamicImage, ImageDecoder, ImageReader, RgbaImage};
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    thread,
    time::SystemTime,
};

const WORKERS: usize = 2;

use crate::large::Source;
const MAX_PIXELS: u64 = 8192 * 8192;
const MAX_DECODE_BYTES: u64 = 512 * 1024 * 1024;
type Raw = (Arc<RgbaImage>, Option<Arc<Source>>);
pub struct Prepared {
    pub colors: ColorImage,
    pub transparent: bool,
    pub dimensions: (u32, u32),
    pub pixels: Arc<RgbaImage>,
    pub source: Option<Arc<Source>>,
}
pub enum Event {
    List(u64, Result<Vec<PathBuf>, String>),
    Preview(u64, Prepared),
    Image(u64, Result<Prepared, String>),
    Tile(u64, Result<Prepared, String>),
    Thumbnail(u64, PathBuf, Result<Arc<RgbaImage>, String>),
}
impl Event {
    fn id(&self) -> u64 {
        match self {
            Self::List(id, _)
            | Self::Image(id, _)
            | Self::Preview(id, _)
            | Self::Tile(id, _)
            | Self::Thumbnail(id, _, _) => *id,
        }
    }
}
enum Kind {
    Load(ChannelMode, usize),
    Scan,
    Preload,
    Thumbnail,
    Tile(Arc<Source>, [u32; 4], ChannelMode),
}
struct Job {
    id: u64,
    path: PathBuf,
    kind: Kind,
    cancelled: AtomicBool,
}
impl Job {
    fn new(id: u64, path: PathBuf, kind: Kind) -> Arc<Self> {
        Arc::new(Self {
            id,
            path,
            kind,
            cancelled: AtomicBool::new(false),
        })
    }
    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
    fn idle(&self) -> bool {
        matches!(self.kind, Kind::Preload | Kind::Thumbnail)
    }
    fn preload(&self) -> bool {
        matches!(self.kind, Kind::Preload)
    }
}
#[derive(Default)]
struct Queue {
    pending: VecDeque<Arc<Job>>,
    running: Vec<Arc<Job>>,
    ready: VecDeque<Event>,
    stopped: bool,
}
impl Queue {
    fn cancel(&mut self, id: u64) {
        self.pending.retain(|j| j.id != id);
        self.ready.retain(|e| e.id() != id);
        for j in &self.running {
            if j.id == id {
                j.cancelled.store(true, Ordering::Relaxed);
            }
        }
    }
    fn take_job(&mut self) -> Option<Arc<Job>> {
        if self.ready.len() + self.running.len() >= WORKERS + 1 {
            return None;
        }
        let idx = self.pending.iter().position(|j| {
            if j.idle()
                && (self.running.iter().any(|r| r.idle()) || self.pending.iter().any(|r| !r.idle()))
            {
                return false;
            }
            matches!(j.kind, Kind::Tile(..))
                || !self
                    .running
                    .iter()
                    .any(|r| r.path == j.path && !r.cancelled())
        })?;
        let job = self.pending.remove(idx)?;
        self.running.push(job.clone());
        Some(job)
    }
}
#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
    cache: Mutex<Cache>,
    thumbnail_cache: Mutex<ThumbnailCache>,
}
pub struct Loader(Arc<Shared>);
impl Loader {
    pub fn new(ctx: &Context) -> Self {
        let shared = Arc::new(Shared::default());
        for _ in 0..WORKERS {
            let state = shared.clone();
            let ctx = ctx.clone();
            thread::spawn(move || worker(&state, &ctx));
        }
        Self(shared)
    }
    fn submit(&self, job: Arc<Job>) {
        let mut q = self.0.queue.lock().unwrap();
        q.cancel(job.id);
        let idx = q
            .pending
            .iter()
            .position(|j| j.idle())
            .unwrap_or(q.pending.len());
        q.pending.insert(idx, job);
        self.0.changed.notify_all();
    }
    pub fn prefetch(&self, paths: Vec<PathBuf>) {
        let mut q = self.0.queue.lock().unwrap();
        q.pending.retain(|j| !j.preload());
        for r in &q.running {
            if r.preload()
                && !paths.contains(&r.path)
                && !q
                    .pending
                    .iter()
                    .any(|j| matches!(j.kind, Kind::Load(..)) && j.path == r.path)
            {
                r.cancelled.store(true, Ordering::Relaxed);
            }
        }
        for path in paths.into_iter().take(4) {
            if !q
                .running
                .iter()
                .any(|r| r.preload() && r.path == path && !r.cancelled())
                && !q.pending.iter().any(|r| r.preload() && r.path == path)
            {
                let index = q
                    .pending
                    .iter()
                    .position(|job| matches!(job.kind, Kind::Thumbnail))
                    .unwrap_or(q.pending.len());
                q.pending.insert(index, Job::new(0, path, Kind::Preload));
            }
        }
        self.0.changed.notify_all();
    }
    #[cfg(test)]
    pub fn contains(&self, path: &Path) -> bool {
        self.0
            .cache
            .lock()
            .unwrap()
            .0
            .iter()
            .any(|(k, _)| k.path == path)
    }
    pub fn trim(&self) {
        if let Ok(mut cache) = self.0.cache.try_lock() {
            cache.trim(budget());
        }
        if let Ok(mut cache) = self.0.thumbnail_cache.try_lock() {
            cache.trim();
        }
    }
    pub fn scan(&self, id: u64, path: PathBuf) {
        self.submit(Job::new(id, path, Kind::Scan));
    }
    pub fn load(&self, id: u64, path: PathBuf, c: ChannelMode, max: usize) {
        self.submit(Job::new(id, path, Kind::Load(c, max)));
    }
    pub fn thumbnail(&self, id: u64, path: PathBuf) {
        let mut q = self.0.queue.lock().unwrap();
        q.cancel(id);
        q.pending.push_back(Job::new(id, path, Kind::Thumbnail));
        self.0.changed.notify_all();
    }
    pub fn tile(&self, id: u64, src: Arc<Source>, rect: [u32; 4], c: ChannelMode) {
        self.submit(Job::new(id, PathBuf::new(), Kind::Tile(src, rect, c)));
    }
    pub fn cancel(&self, id: u64) {
        self.0.queue.lock().unwrap().cancel(id);
        self.0.changed.notify_all();
    }
    pub fn poll(&self) -> Option<Event> {
        let mut q = self.0.queue.lock().unwrap();
        let index = q
            .ready
            .iter()
            .position(|event| !matches!(event, Event::Thumbnail(..)))
            .unwrap_or(0);
        let result = q.ready.remove(index);
        if result.is_some() {
            self.0.changed.notify_one();
        }
        result
    }
}
impl Drop for Loader {
    fn drop(&mut self) {
        let mut q = self.0.queue.lock().unwrap();
        q.stopped = true;
        for r in &q.running {
            r.cancelled.store(true, Ordering::Relaxed);
        }
        self.0.changed.notify_all();
    }
}
fn worker(shared: &Shared, ctx: &Context) {
    loop {
        let job = {
            let mut q = shared.queue.lock().unwrap();
            loop {
                if q.stopped {
                    return;
                }
                if let Some(j) = q.take_job() {
                    break j;
                }
                q = shared.changed.wait(q).unwrap();
            }
        };
        let event = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &job.kind {
            Kind::Scan => Some(Event::List(job.id, enumerate_images(&job))),
            Kind::Tile(src, rect, channel) => Some(Event::Tile(
                job.id,
                src.region(*rect, &job.cancelled)
                    .and_then(|image| prepare(&Arc::new(image), *channel, &job.cancelled)),
            )),
            Kind::Preload => {
                let _ = cached(shared, ctx, &job, 16384, None);
                None
            }
            Kind::Thumbnail => Some(Event::Thumbnail(
                job.id,
                job.path.clone(),
                cached_thumbnail(shared, &job),
            )),
            Kind::Load(channel, side) => Some(Event::Image(
                job.id,
                cached(shared, ctx, &job, *side, Some(*channel)).and_then(|(pixels, src)| {
                    let mut p = prepare(&pixels, *channel, &job.cancelled)?;
                    if let Some(s) = src {
                        p.dimensions = s.dimensions();
                        p.source = Some(s);
                    }
                    Ok(p)
                }),
            )),
        }))
        .unwrap_or_else(|_| {
            let e = "图片数据损坏，读取失败".to_owned();
            match job.kind {
                Kind::Preload => None,
                Kind::Scan => Some(Event::List(job.id, Err(e))),
                Kind::Tile(..) => Some(Event::Tile(job.id, Err(e))),
                Kind::Thumbnail => Some(Event::Thumbnail(job.id, job.path.clone(), Err(e))),
                _ => Some(Event::Image(job.id, Err(e))),
            }
        });
        let mut q = shared.queue.lock().unwrap();
        q.running.retain(|j| !Arc::ptr_eq(j, &job));
        let publish = !q.stopped && !job.cancelled() && event.is_some();
        if publish {
            q.ready.push_back(event.unwrap());
        }
        drop(q);
        shared.changed.notify_all();
        if publish {
            ctx.request_repaint();
        }
    }
}
fn enumerate_images(job: &Job) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for entry in fs::read_dir(&job.path).map_err(error_text)?.flatten() {
        if job.cancelled() {
            return Err("已取消".into());
        }
        let path = entry.path();
        if is_supported(&path)
            && entry
                .file_type()
                .is_ok_and(|t| t.is_file() || (t.is_symlink() && path.is_file()))
        {
            files.push(path);
        }
    }
    files.sort_by_cached_key(|p| p.file_name().map(|name| name.to_ascii_lowercase()));
    Ok(files)
}

#[derive(PartialEq)]
struct CacheKey {
    path: PathBuf,
    modified: SystemTime,
    bytes: u64,
}

fn budget_for(available: u64) -> usize {
    ((available / 10) as usize).clamp(16 << 20, 768 << 20)
}
fn budget() -> usize {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX::default();
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: m has its Windows ABI size and remains writable for this call.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return 96 << 20;
    }
    budget_for(m.ullAvailPhys)
}
#[derive(Default)]
struct Cache(VecDeque<(CacheKey, Raw)>);
impl Cache {
    fn get(&mut self, key: &CacheKey) -> Option<Raw> {
        let idx = self.0.iter().position(|(k, _)| k == key)?;
        let item = self.0.remove(idx)?;
        let out = item.1.clone();
        self.0.push_front(item);
        Some(out)
    }
    fn trim(&mut self, bytes: usize) {
        let mut total = self
            .0
            .iter()
            .map(|(_, r)| r.0.as_raw().capacity())
            .sum::<usize>();
        while total > bytes || self.0.len() > 32 {
            let Some((_, r)) = self.0.pop_back() else {
                break;
            };
            total -= r.0.as_raw().capacity();
        }
    }
}

const THUMBNAIL_CACHE_BYTES: usize = 16 << 20;
const THUMBNAIL_CACHE_ITEMS: usize = 256;
const THUMBNAIL_DECODE_BYTES: u64 = 64 << 20;

#[derive(Default)]
struct ThumbnailCache(VecDeque<(CacheKey, Arc<RgbaImage>)>);
impl ThumbnailCache {
    fn get(&mut self, key: &CacheKey) -> Option<Arc<RgbaImage>> {
        let idx = self.0.iter().position(|(k, _)| k == key)?;
        let item = self.0.remove(idx)?;
        let image = item.1.clone();
        self.0.push_front(item);
        Some(image)
    }

    fn insert(&mut self, key: CacheKey, image: Arc<RgbaImage>) {
        self.0.retain(|(old, _)| old.path != key.path);
        self.0.push_front((key, image));
        self.trim();
    }

    fn trim(&mut self) {
        let mut total = self
            .0
            .iter()
            .map(|(_, image)| image.as_raw().capacity())
            .sum::<usize>();
        while total > THUMBNAIL_CACHE_BYTES || self.0.len() > THUMBNAIL_CACHE_ITEMS {
            let Some((_, image)) = self.0.pop_back() else {
                break;
            };
            total -= image.as_raw().capacity();
        }
    }
}

fn cached(
    shared: &Shared,
    ctx: &Context,
    j: &Job,
    side: usize,
    channel: Option<ChannelMode>,
) -> Result<Raw, String> {
    let file = fs::metadata(&j.path).map_err(error_text)?;
    let key = CacheKey {
        path: j.path.clone(),
        bytes: file.len(),
        modified: file.modified().map_err(error_text)?,
    };
    let budget = budget();
    {
        let mut cache = shared.cache.lock().unwrap();
        cache.trim(budget);
        if let Some(hit) = cache.get(&key) {
            let (w, h) = hit.0.dimensions();
            if w.max(h) as usize <= side {
                return Ok(hit);
            }
        }
    }
    // Probe common formats cheaply. Avoid COM setup and additional decode passes
    // on the small images most frequently encountered during folder navigation.
    let format = j
        .path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let dims = if matches!(
        format.as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "ico" | "hdr" | "bmp"
    ) {
        image::image_dimensions(&j.path).ok()
    } else {
        None
    };
    let dedicated = crate::formats::dedicated(&format);
    let skip_large = dedicated
        || dims.is_some_and(|(w, h)| {
            w.max(h) as usize <= side && u64::from(w) * u64::from(h) < 16_000_000
        });
    let skip_small =
        dedicated || dims.is_some_and(|(w, h)| u64::from(w) * u64::from(h) < 4_000_000);
    if j.cancelled() {
        return Err("已取消".into());
    }
    let large = if skip_large {
        None
    } else {
        crate::large::open(&j.path, side, &j.cancelled)?
    };
    let raw = if let Some((src, preview)) = large {
        (Arc::new(preview), Some(src))
    } else {
        if let Some(c) = channel {
            let small = if skip_small {
                None
            } else {
                crate::large::preview(&j.path, side, &j.cancelled)
            };
            if let Some(small) = small {
                let mut p = prepare(&Arc::new(small), c, &j.cancelled)?;
                if let Some(size) = dims.or_else(|| image::image_dimensions(&j.path).ok()) {
                    p.dimensions = size;
                }
                let mut q = shared.queue.lock().unwrap();
                if j.cancelled() {
                    return Err("已取消".into());
                }
                q.ready.push_back(Event::Preview(j.id, p));
                drop(q);
                ctx.request_repaint();
            }
        } else if let Some((w, h)) = dims.or_else(|| image::image_dimensions(&j.path).ok()) {
            if u64::from(w) * u64::from(h) > budget as u64 / 4 {
                return Err("预加载超出缓存".into());
            }
        }
        if j.cancelled() {
            return Err("已取消".into());
        }
        (Arc::new(decode_image(&j.path, side, &j.cancelled)?), None)
    };
    if !j.cancelled() && raw.0.as_raw().capacity() <= budget {
        let mut cache = shared.cache.lock().unwrap();
        cache.0.retain(|(k, _)| k.path != key.path);
        cache.0.push_front((key, raw.clone()));
        cache.trim(budget);
    }
    Ok(raw)
}

fn cached_thumbnail(shared: &Shared, job: &Job) -> Result<Arc<RgbaImage>, String> {
    let metadata = fs::metadata(&job.path).map_err(error_text)?;
    let key = CacheKey {
        path: job.path.clone(),
        bytes: metadata.len(),
        modified: metadata.modified().map_err(error_text)?,
    };
    if let Some(image) = shared.thumbnail_cache.lock().unwrap().get(&key) {
        return Ok(image);
    }
    if job.cancelled() {
        return Err("已取消".into());
    }
    // Reuse an existing full image or overview without promoting it in the
    // main LRU. Never keep its allocation alive in the thumbnail cache.
    const SIDE: usize = 128;
    let cached = shared
        .cache
        .lock()
        .unwrap()
        .0
        .iter()
        .find(|(k, _)| k == &key)
        .map(|(_, raw)| raw.0.clone());
    let image = if let Some(pixels) = cached {
        let (w, h) = pixels.dimensions();
        let scale = (SIDE as f64 / w.max(h) as f64).min(1.0);
        let scaled = |v: u32| (v as f64 * scale).round().max(1.0) as u32;
        image::imageops::thumbnail(pixels.as_ref(), scaled(w), scaled(h))
    } else {
        thumbnail_image(&job.path, SIDE, &job.cancelled)?
    };
    if job.cancelled() {
        return Err("已取消".into());
    }
    let image = Arc::new(image);
    if image.as_raw().capacity() <= THUMBNAIL_CACHE_BYTES {
        shared
            .thumbnail_cache
            .lock()
            .unwrap()
            .insert(key, image.clone());
    }
    Ok(image)
}

pub(crate) fn thumbnail_image(
    path: &Path,
    max_side: usize,
    cancel: &AtomicBool,
) -> Result<RgbaImage, String> {
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if crate::formats::dedicated(&ext) {
        return crate::formats::decode(path, &ext, max_side.clamp(1, 4096) as u32, cancel);
    }
    if let Some(image) = crate::large::thumbnail(path, max_side, cancel)? {
        return Ok(image);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("已取消".into());
    }
    // Formats without a safe scaled WIC or row decoder use a strictly bounded
    // fallback. This never allocates a full-resolution buffer above 64 MiB.
    let input = Cancellable {
        file: File::open(path).map_err(error_text)?,
        cancel,
    };
    let format = if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("apng"))
    {
        image::ImageFormat::Png
    } else {
        image::ImageFormat::from_path(path).map_err(error_text)?
    };
    let mut reader = ImageReader::with_format(std::io::BufReader::new(input), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(THUMBNAIL_DECODE_BYTES);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().map_err(error_text)?;
    if decoder.total_bytes() > THUMBNAIL_DECODE_BYTES {
        return Err("此格式的图片过大，已跳过缩略图解码".into());
    }
    limits.reserve(decoder.total_bytes()).map_err(error_text)?;
    decoder.set_limits(limits).map_err(error_text)?;
    let image = DynamicImage::from_decoder(decoder).map_err(error_text)?;
    let limit = max_side.clamp(1, 4096) as u32;
    let image = if image.width().max(image.height()) > limit {
        image.thumbnail(limit, limit)
    } else {
        image
    }
    .into_rgba8();
    if cancel.load(Ordering::Relaxed) {
        return Err("已取消".into());
    }
    Ok(image)
}

fn check_size((width, height): (u32, u32), max_side: usize) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err("图片尺寸无效".into());
    }
    if width.max(height) as usize > max_side {
        return Err(format!(
            "图片 {width}×{height} 超出显卡纹理边长上限 {max_side}"
        ));
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(format!(
            "图片 {width}×{height} 超出单图像素上限 {MAX_PIXELS}"
        ));
    }
    Ok(())
}

fn error_text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

// Allow a cancelled decode to stop during file reads as well as between stages.
struct Cancellable<'a> {
    file: File,
    cancel: &'a AtomicBool,
}
impl Read for Cancellable<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("已取消"));
        }
        let limit = b.len().min(256 * 1024);
        self.file.read(&mut b[..limit])
    }
}
impl Seek for Cancellable<'_> {
    fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(p)
    }
}

fn decode_image(path: &Path, max_side: usize, cancel: &AtomicBool) -> Result<RgbaImage, String> {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    let lower = extension.to_ascii_lowercase();
    if crate::formats::dedicated(&lower) {
        let pixels = crate::formats::decode(path, &lower, 0, cancel)?;
        check_size(pixels.dimensions(), max_side)?;
        return Ok(pixels);
    }
    if extension.eq_ignore_ascii_case("dds") {
        return decode_dds(File::open(path).map_err(error_text)?, max_side);
    }
    if extension.eq_ignore_ascii_case("psd") {
        return decode_psd(File::open(path).map_err(error_text)?, max_side);
    }
    let input = Cancellable {
        file: File::open(path).map_err(error_text)?,
        cancel,
    };
    let format = if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("apng"))
    {
        image::ImageFormat::Png
    } else {
        image::ImageFormat::from_path(path).map_err(error_text)?
    };
    let mut reader = ImageReader::with_format(std::io::BufReader::new(input), format);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().map_err(error_text)?;
    check_size(decoder.dimensions(), max_side)?;
    limits.reserve(decoder.total_bytes()).map_err(error_text)?;
    decoder.set_limits(limits).map_err(error_text)?;
    DynamicImage::from_decoder(decoder)
        .map(DynamicImage::into_rgba8)
        .map_err(error_text)
}

fn decode_dds(mut file: File, max_side: usize) -> Result<RgbaImage, String> {
    // Dds::read consumes its entire reader. Bound it to the header first,
    // then read only the first face, first depth slice and base mip level.
    let dds = image_dds::ddsfile::Dds::read((&mut file).take(148)).map_err(error_text)?;
    let (width, height) = (dds.get_width(), dds.get_height());
    check_size((width, height), max_side)?;
    let image_format =
        image_dds::dds_image_format(&dds).map_err(|_| "不支持的 DDS 纹理格式".to_owned())?;
    let offset = if dds.header10.is_some() { 148 } else { 128 };
    let rows = height.div_ceil(dds.get_pitch_height());
    let size = dds
        .get_pitch()
        .map(|p| u64::from(p) * u64::from(rows))
        .or_else(|| dds.header.linear_size.map(u64::from))
        .ok_or("DDS 纹理数据长度无效")?;
    if size == 0
        || size > MAX_DECODE_BYTES
        || offset + size > file.metadata().map_err(error_text)?.len()
    {
        return Err("DDS 首层数据不完整或过大".into());
    }
    file.seek(SeekFrom::Start(offset)).map_err(error_text)?;
    let mut data = vec![0; size as usize];
    file.read_exact(&mut data).map_err(error_text)?;
    image_dds::Surface {
        width,
        height,
        depth: 1,
        layers: 1,
        mipmaps: 1,
        image_format,
        data,
    }
    .decode_rgba8()
    .map_err(error_text)?
    .into_image()
    .map_err(error_text)
}

fn decode_psd(mut file: File, max_side: usize) -> Result<RgbaImage, String> {
    // The PSD preview uses only the merged image. Skip layer/resource payloads
    // instead of parsing and allocating every individual layer.
    let mut bytes = vec![0; 38];
    file.read_exact(&mut bytes[..26]).map_err(error_text)?;
    if &bytes[..6] != b"8BPS\x00\x01" {
        return Err("PSD 文件头无效".into());
    }
    let width = u32::from_be_bytes(bytes[18..22].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[14..18].try_into().unwrap());
    check_size((width, height), max_side)?;
    let mut len = [0; 4];
    for _ in 0..3 {
        file.read_exact(&mut len).map_err(error_text)?;
        file.seek(SeekFrom::Current(i64::from(u32::from_be_bytes(len))))
            .map_err(error_text)?;
    }
    let remaining = file
        .metadata()
        .map_err(error_text)?
        .len()
        .saturating_sub(file.stream_position().map_err(error_text)?);
    if !(2..=MAX_DECODE_BYTES).contains(&remaining) {
        return Err("PSD 合成图数据不完整或过大".into());
    }
    bytes.resize(38 + remaining as usize, 0);
    file.read_exact(&mut bytes[38..]).map_err(error_text)?;
    decode_psd_composite(&bytes, width, height)
}

fn decode_psd_composite(bytes: &[u8], width: u32, height: u32) -> Result<RgbaImage, String> {
    let channels = u16::from_be_bytes([bytes[12], bytes[13]]) as usize;
    let depth = u16::from_be_bytes([bytes[22], bytes[23]]);
    if !(1..=56).contains(&channels) || !matches!(depth, 8 | 16) {
        return Err("PSD 通道数或位深不受支持".into());
    }
    let rows = channels * height as usize;
    let payload = &bytes[40..];
    match u16::from_be_bytes([bytes[38], bytes[39]]) {
        0 => {
            if payload.len() != rows * width as usize * usize::from(depth / 8) {
                return Err("PSD 合成图数据长度无效".into());
            }
        }
        1 => {
            let table = payload.get(..rows * 2).ok_or("PSD 行长度表不完整")?;
            let encoded_len = table
                .chunks_exact(2)
                .map(|p| u16::from_be_bytes([p[0], p[1]]) as usize)
                .sum::<usize>();
            if encoded_len > payload.len() - table.len() {
                return Err("PSD 行数据不完整".into());
            }
        }
        // psd 0.3 panics on ZIP-compressed composites.
        _ => return Err("PSD 合成图压缩方式不受支持".into()),
    }
    let psd = psd::Psd::from_bytes(bytes).map_err(error_text)?;
    RgbaImage::from_raw(width, height, psd.rgba()).ok_or_else(|| "PSD 合成图尺寸不匹配".into())
}

pub(crate) fn prepare(
    rgba: &Arc<RgbaImage>,
    mode: ChannelMode,
    cancelled: &AtomicBool,
) -> Result<Prepared, String> {
    let size = [rgba.width() as usize, rgba.height() as usize];
    if cancelled.load(Ordering::Relaxed) {
        return Err("已取消".into());
    }
    let mut pixels = Vec::with_capacity(size[0] * size[1]);
    let mut transparent = false;
    for batch in rgba.as_raw().chunks(256 * 1024) {
        if cancelled.load(Ordering::Relaxed) {
            return Err("已取消".into());
        }
        let chunks = batch.chunks_exact(4);
        match mode {
            ChannelMode::Rgba => pixels.extend(chunks.map(|p| {
                transparent |= p[3] != 255;
                Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3])
            })),
            ChannelMode::Rgb => pixels.extend(chunks.map(|p| Color32::from_rgb(p[0], p[1], p[2]))),
            _ => {
                let channel = match mode {
                    ChannelMode::Red => 0,
                    ChannelMode::Green => 1,
                    ChannelMode::Blue => 2,
                    _ => 3,
                };
                pixels.extend(chunks.map(|p| Color32::from_gray(p[channel])));
            }
        }
    }
    Ok(Prepared {
        colors: ColorImage::new(size, pixels),
        pixels: rgba.clone(),
        dimensions: rgba.dimensions(),
        source: None,
        transparent,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_keep_original_values_even_for_transparent_pixels() {
        let rgba = RgbaImage::from_raw(1, 1, vec![33, 44, 55, 0]).unwrap();
        let rgba = Arc::new(rgba);
        let convert = |mode| prepare(&rgba, mode, &AtomicBool::new(false)).unwrap();
        assert!(convert(ChannelMode::Rgba).transparent);
        assert!(!convert(ChannelMode::Rgb).transparent);
        assert_eq!(
            convert(ChannelMode::Rgb).colors.pixels[0],
            Color32::from_rgb(33, 44, 55)
        );
        for (mode, value) in [
            (ChannelMode::Red, 33),
            (ChannelMode::Green, 44),
            (ChannelMode::Blue, 55),
            (ChannelMode::Alpha, 0),
        ] {
            assert_eq!(convert(mode).colors.pixels[0], Color32::from_gray(value));
        }
        assert!(prepare(&rgba, ChannelMode::Rgb, &AtomicBool::new(true)).is_err());
    }

    #[test]
    fn cache_pressure_and_priority() {
        assert_eq!(budget_for(8 << 20), 16 << 20);
        assert_eq!(budget_for(1024 << 20), 107374182);
        assert_eq!(budget_for(64 << 30), 768 << 20);
        let mut cache = Cache::default();
        for s in ["a", "b", "c"] {
            cache.0.push_back((
                CacheKey {
                    path: s.into(),
                    modified: SystemTime::UNIX_EPOCH,
                    bytes: 4,
                },
                (Arc::new(RgbaImage::new(1, 1)), None),
            ));
        }
        cache.trim(8);
        assert_eq!(cache.0.len(), 2);
        let loader = Loader(Arc::new(Shared::default()));
        loader.prefetch(vec!["1".into(), "2".into(), "3".into()]);
        loader.load(99, "front".into(), ChannelMode::Rgba, 1024);
        let mut q = loader.0.queue.lock().unwrap();
        assert_eq!(q.take_job().unwrap().id, 99);
        assert_eq!(q.take_job().unwrap().path, PathBuf::from("1"));
        assert!(q.take_job().is_none());
    }

    #[test]
    fn thumbnail_cache_is_bounded_and_navigation_preloads_stay_ahead() {
        let mut cache = ThumbnailCache::default();
        for index in 0..=THUMBNAIL_CACHE_ITEMS {
            cache.insert(
                CacheKey {
                    path: format!("{index}").into(),
                    modified: SystemTime::UNIX_EPOCH,
                    bytes: 1,
                },
                Arc::new(RgbaImage::new(2, 2)),
            );
        }
        assert_eq!(cache.0.len(), THUMBNAIL_CACHE_ITEMS);
        assert_eq!(cache.0.front().unwrap().0.path, PathBuf::from("256"));
        assert_eq!(cache.0.back().unwrap().0.path, PathBuf::from("1"));

        let loader = Loader(Arc::new(Shared::default()));
        loader.thumbnail(10, "thumb.png".into());
        loader.prefetch(vec!["next.png".into()]);
        loader.load(11, "current.png".into(), ChannelMode::Rgba, 1024);
        let mut queue = loader.0.queue.lock().unwrap();
        assert_eq!(queue.take_job().unwrap().id, 11);
        assert_eq!(queue.take_job().unwrap().path, PathBuf::from("next.png"));
        queue.running.clear();
        assert_eq!(queue.take_job().unwrap().id, 10);

        drop(queue);
        let loader = Loader(Arc::new(Shared::default()));
        loader.thumbnail(20, "same.png".into());
        let running_thumb = loader.0.queue.lock().unwrap().take_job().unwrap();
        loader.cancel(20);
        loader.load(21, "same.png".into(), ChannelMode::Rgba, 1024);
        assert!(running_thumb.cancelled());
        assert_eq!(
            loader.0.queue.lock().unwrap().take_job().unwrap().id,
            21,
            "foreground image decoding must not wait behind its thumbnail"
        );
    }

    #[test]
    fn navigating_to_running_preload_preserves_its_decode() {
        let loader = Loader(Arc::new(Shared::default()));
        loader.prefetch(vec!["next.png".into()]);
        let running = loader.0.queue.lock().unwrap().take_job().unwrap();
        loader.load(50, "next.png".into(), ChannelMode::Rgba, 8192);
        loader.prefetch(vec!["another.png".into()]);
        assert!(!running.cancelled());
        let mut q = loader.0.queue.lock().unwrap();
        assert!(q.take_job().is_none());
        q.running.clear();
        assert_eq!(q.take_job().unwrap().id, 50);
    }

    #[test]
    fn size_checks_guard_texture_and_memory_limits() {
        assert!(check_size((8192, 8192), 8192).is_ok());
        assert!(check_size((8193, 2), 8192).is_err());
        assert!(check_size((16384, 16384), 16384).is_err());
        assert!(check_size((0, 4), 4096).is_err());
    }

    #[test]
    fn queue_cancels_queued_running_and_completed_jobs() {
        let mut q = Queue::default();
        for (id, path) in [(1, "a"), (2, "a"), (3, "b")] {
            q.pending.push_back(Arc::new(Job {
                id,
                path: path.into(),
                kind: Kind::Scan,
                cancelled: AtomicBool::new(false),
            }));
        }
        let first = q.take_job().unwrap();
        assert_eq!(first.id, 1);
        assert_eq!(q.take_job().unwrap().id, 3);
        assert!(q.take_job().is_none());
        q.cancel(1);
        assert!(first.cancelled());
        q.cancel(2);
        assert!(q.pending.is_empty());
        q.ready.push_back(Event::List(4, Ok(vec![])));
        q.cancel(4);
        assert!(q.ready.is_empty());
    }
    #[test]
    fn merged_psd_checks_raw_pixels_and_rejects_invalid_payloads() {
        let mut bytes = vec![0; 40];
        bytes[..6].copy_from_slice(b"8BPS\x00\x01");
        bytes[13] = 3;
        bytes[17] = 1;
        bytes[21] = 1;
        bytes[23] = 8;
        bytes[25] = 3;
        bytes.extend([12, 34, 56]);
        let rgba = decode_psd_composite(&bytes, 1, 1).unwrap();
        assert_eq!(rgba.into_raw(), vec![12, 34, 56, 255]);
        bytes.pop();
        assert!(decode_psd_composite(&bytes, 1, 1).is_err());
        bytes[39] = 1;
        assert!(decode_psd_composite(&bytes, 1, 1).is_err());
        bytes[39] = 2;
        assert!(decode_psd_composite(&bytes, 1, 1).is_err());
    }
}
