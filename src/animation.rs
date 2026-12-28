//! Streaming animation. Both viewers drive one decoder on a background thread.
//! Keep the current frame and at most one converted successor. Never collect frames.
use crate::{
    loader::{prepare, Prepared},
    ChannelMode,
};
use image::{metadata::LoopCount, AnimationDecoder, Frames, ImageDecoder, RgbaImage};
use std::{
    cell::RefCell,
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
const MAX_PIXELS: u64 = 8_388_608;
const MAX_INPUT: u64 = 96 << 20;

pub(crate) fn candidate(path: &Path) -> bool {
    path.extension().is_some_and(|s| {
        ["gif", "png", "apng", "webp"]
            .iter()
            .any(|e| s.eq_ignore_ascii_case(e))
    })
}

// PNG decoders may read large ancillary chunks just to probe an animation.
// Inspect the chunk headers up to IDAT only, without loading the chunk bodies.
fn animated_png(file: &mut (impl Read + Seek)) -> Option<bool> {
    let mut magic = [0; 8];
    file.read_exact(&mut magic).ok()?;
    if &magic != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    for _ in 0..128 {
        let mut h = [0; 8];
        file.read_exact(&mut h).ok()?;
        match &h[4..] {
            b"acTL" => return Some(true),
            b"IDAT" | b"IEND" => return Some(false),
            _ => {
                file.seek(SeekFrom::Current(
                    i64::from(u32::from_be_bytes(h[..4].try_into().ok()?)) + 4,
                ))
                .ok()?;
            }
        }
    }
    None
}

fn frames(path: &Path) -> Option<(Frames<'static>, LoopCount)> {
    use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let mut f = File::open(path).ok()?;
    if f.metadata().ok()?.len() > MAX_INPUT {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(96 << 20);
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    let valid = |(w, h): (u32, u32)| {
        w.min(h) > 0 && w.max(h) <= 16384 && u64::from(w) * u64::from(h) <= MAX_PIXELS
    };
    let (iter, loops) = match ext.as_str() {
        "gif" => {
            let mut d = GifDecoder::new(BufReader::new(f)).ok()?;
            if !valid(d.dimensions()) {
                return None;
            }
            d.set_limits(limits).ok()?;
            let n = d.loop_count();
            (d.into_frames(), n)
        }
        "png" | "apng" => {
            if !animated_png(&mut BufReader::new(&mut f))? {
                return None;
            }
            f.rewind().ok()?;
            let d = PngDecoder::with_limits(BufReader::new(f), limits).ok()?;
            if !valid(d.dimensions()) || !d.is_apng().ok()? {
                return None;
            }
            let d = d.apng().ok()?;
            let n = d.loop_count();
            (d.into_frames(), n)
        }
        "webp" => {
            let mut header = [0; 21];
            f.read_exact(&mut header).ok()?;
            if &header[12..16] != b"VP8X" || header[20] & 2 == 0 {
                return None;
            }
            f.rewind().ok()?;
            let mut d = WebPDecoder::new(BufReader::new(f)).ok()?;
            if !valid(d.dimensions()) || !d.has_animation() {
                return None;
            }
            d.set_limits(limits).ok()?;
            let n = d.loop_count();
            (d.into_frames(), n)
        }
        _ => return None,
    };
    Some((iter, loops))
}

pub(crate) struct Stream {
    path: PathBuf,
    iter: Frames<'static>,
    repeats: Option<u32>,
    pending: Option<image::Frame>,
}
impl Stream {
    fn open(path: &Path) -> Option<Self> {
        let (mut iter, n) = frames(path)?;
        let first = iter.next()?.ok()?;
        let second = iter.next()?.ok()?;
        let repeats = match n {
            LoopCount::Infinite => None,
            LoopCount::Finite(n) => Some(n.get().saturating_sub(1)),
        };
        let iter = Frames::new(Box::new(std::iter::once(Ok(second)).chain(iter)));
        Some(Self {
            path: path.to_owned(),
            iter,
            repeats,
            pending: Some(first),
        })
    }
    fn next(&mut self, edge: u32) -> Option<(RgbaImage, u32)> {
        let frame = if let Some(first) = self.pending.take() {
            first
        } else if let Some(result) = self.iter.next() {
            result.ok()?
        } else {
            if let Some(left) = self.repeats.as_mut() {
                *left = left.checked_sub(1)?;
            }
            self.iter = frames(&self.path)?.0;
            self.iter.next()?.ok()?
        };
        let (num, den) = frame.delay().numer_denom_ms();
        let ms = num.saturating_add(den / 2).checked_div(den).unwrap_or(100);
        let delay = if ms < 10 { 100 } else { ms.clamp(16, 60_000) };
        let mut image = frame.into_buffer();
        if edge > 0 && image.width().max(image.height()) > edge {
            image = image::DynamicImage::ImageRgba8(image)
                .thumbnail(edge, edge)
                .into_rgba8();
        }
        Some((image, delay))
    }
}

thread_local! {static QUICK:RefCell<Option<Stream>>=const{RefCell::new(None)};}

// The quick viewer always calls this on its high-resolution worker. It passes
// a path to start, null to advance, and edge 0 to release the file immediately.
#[no_mangle]
unsafe extern "C" fn quick_animation(
    name: *const u16,
    edge: i32,
    rgba: *mut *mut u8,
    width: *mut i32,
    height: *mut i32,
) -> i32 {
    std::panic::catch_unwind(|| {
        QUICK.with(|slot| {
            let mut stream = slot.borrow_mut();
            if !(1..=2560).contains(&edge) {
                *stream = None;
                return None;
            }
            if !name.is_null() {
                *stream = None;
                let n = (0..32768).find(|&n| *name.add(n) == 0)?;
                let path = PathBuf::from(std::ffi::OsString::from_wide(
                    std::slice::from_raw_parts(name, n),
                ));
                crate::preview::local(&path)?;
                *stream = Stream::open(&path);
            }
            if rgba.is_null() || width.is_null() || height.is_null() {
                return None;
            }
            let Some((frame, delay)) = stream.as_mut()?.next(edge as u32) else {
                *stream = None;
                return None;
            };
            *width = frame.width() as i32;
            *height = frame.height() as i32;
            *rgba = Box::into_raw(frame.into_raw().into_boxed_slice()).cast();
            Some(delay as i32)
        })
    })
    .ok()
    .flatten()
    .unwrap_or(0)
}

struct Session {
    received: Receiver<(Prepared, u32)>,
    advance: SyncSender<()>,
    cancelled: Arc<AtomicBool>,
    due: Instant,
    started: bool,
    paused: bool,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}
#[derive(Default)]
pub(crate) struct Player {
    session: Option<Session>,
    worker: Option<Worker>,
}

// Queue only the latest path. A full wake channel means the thread already
// has a notification, so replacing the job cannot lose the final selection.
struct Worker {
    pending: Arc<Mutex<Option<Play>>>,
    wake: Option<SyncSender<()>>,
    handle: Option<std::thread::JoinHandle<()>>,
}
impl Worker {
    fn new() -> Self {
        let pending = Arc::new(Mutex::new(None::<Play>));
        let next = pending.clone();
        let (wake, recv) = mpsc::sync_channel(1);
        let handle = std::thread::spawn(move || {
            while recv.recv().is_ok() {
                let job = next.lock().unwrap().take();
                if let Some(job) = job {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.run()));
                    let ctx = job.ctx.clone();
                    drop(job);
                    ctx.request_repaint();
                }
            }
        });
        Self {
            pending,
            wake: Some(wake),
            handle: Some(handle),
        }
    }
    fn put(&self, job: Play) {
        *self.pending.lock().unwrap() = Some(job);
        let _ = self.wake.as_ref().unwrap().try_send(());
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.wake.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
struct Play {
    path: PathBuf,
    channel: ChannelMode,
    tx: SyncSender<(Prepared, u32)>,
    rx: Receiver<()>,
    cancel: Arc<AtomicBool>,
    ctx: egui::Context,
}
impl Play {
    fn run(&self) {
        if self.cancel.load(Ordering::Relaxed) {
            return;
        }
        let Some(mut stream) = Stream::open(&self.path) else {
            return;
        };
        while !self.cancel.load(Ordering::Relaxed) {
            let Some((img, delay)) = stream.next(0) else {
                break;
            };
            let Ok(prepared) = prepare(&Arc::new(img), self.channel, &self.cancel) else {
                break;
            };
            if self.tx.send((prepared, delay)).is_err() {
                break;
            }
            self.ctx.request_repaint();
            if self.rx.recv().is_err() {
                break;
            }
        }
    }
}
impl Player {
    pub fn stop(&mut self) {
        self.session = None;
    }
    pub fn start(&mut self, ctx: &egui::Context, path: &Path, channel: ChannelMode) {
        self.stop();
        if !candidate(path) {
            return;
        }
        let worker = self.worker.get_or_insert_with(Worker::new);
        let (tx, received) = mpsc::sync_channel(1);
        let (advance, rx) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Play {
            path: path.to_owned(),
            channel,
            tx,
            rx,
            cancel: cancel.clone(),
            ctx: ctx.clone(),
        };
        worker.put(job);
        self.session = Some(Session {
            received,
            advance,
            cancelled: cancel,
            due: Instant::now(),
            started: false,
            paused: false,
        });
    }
    pub fn active(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.started)
    }
    pub fn paused(&self) -> bool {
        self.session.as_ref().is_some_and(|s| s.paused)
    }
    pub fn toggle(&mut self) {
        if let Some(s) = self.session.as_mut().filter(|s| s.started) {
            s.paused = !s.paused;
            s.due = Instant::now();
        }
    }
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<Prepared> {
        let s = self.session.as_mut()?;
        if s.paused || ctx.input(|i| i.viewport().minimized == Some(true)) {
            return None;
        }
        let now = Instant::now();
        if now < s.due {
            ctx.request_repaint_after(s.due - now);
            return None;
        }
        match s.received.try_recv() {
            Ok((frame, ms)) => {
                s.started = true;
                let delay = Duration::from_millis(ms as u64);
                s.due = now + delay;
                ctx.request_repaint_after(delay);
                let _ = s.advance.try_send(());
                Some(frame)
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.stop();
                None
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(ext: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/motion.{ext}"))
    }
    #[test]
    fn streams_preserve_frame_order_delays_and_looping() {
        for ext in ["gif", "apng", "webp"] {
            let path = fixture(ext);
            let mut s = Stream::open(&path).unwrap_or_else(|| panic!("{ext}"));
            for (color, ms) in [
                ([255, 0, 0, 255], 240),
                ([0, 0, 255, 255], 320),
                ([255, 0, 0, 255], 240),
            ] {
                let (img, time) = s.next(8).unwrap();
                assert_eq!(img.dimensions(), (8, 5));
                assert_eq!(img.get_pixel(3, 3).0, color, "{ext}");
                assert_eq!(ms, time, "{ext}");
            }
            s.repeats = Some(0);
            assert!(s.next(0).is_some());
            assert!(s.next(0).is_none());
        }
    }
    #[test]
    fn static_png_and_oversized_gif_are_rejected() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/previews/side-a.png");
        assert!(Stream::open(&path).is_none());
        let tmp = std::env::temp_dir().join(format!("超限 动图 {}.gif", std::process::id()));
        let mut bytes = std::fs::read(fixture("gif")).unwrap();
        bytes[6..10].copy_from_slice(&[0, 16, 0, 16]);
        std::fs::write(&tmp, bytes).unwrap();
        assert!(frames(&tmp).is_none());
        std::fs::remove_file(tmp).unwrap();
    }
    #[test]
    fn rapid_switch_keeps_last_job_and_pause_preserves_next_frame() {
        let mut player = Player::default();
        let ctx = egui::Context::default();
        let path = fixture("gif");
        for _ in 0..120 {
            player.start(&ctx, &path, ChannelMode::Red);
        }
        player.start(&ctx, &fixture("webp"), ChannelMode::Rgba);
        let wait = |player: &mut Player| {
            let start = Instant::now();
            loop {
                if let Some(frame) = player.poll(&ctx) {
                    break frame;
                }
                assert!(start.elapsed() < Duration::from_secs(3));
                std::thread::sleep(Duration::from_millis(3));
            }
        };
        assert_eq!(wait(&mut player).colors.pixels[0], egui::Color32::RED);
        player.toggle();
        assert!(player.paused());
        assert!(player.poll(&ctx).is_none());
        player.toggle();
        assert_eq!(wait(&mut player).colors.pixels[0], egui::Color32::BLUE);
        player.stop();
        assert!(!player.active());
    }
    #[test]
    fn selected_animation_changes_canvas_and_stops_when_comparing() {
        let ctx = egui::Context::default();
        let mut app = crate::ImageApp::new(&ctx, vec![]);
        app.open(fixture("apng"), false);
        let t = Instant::now();
        loop {
            app.poll(&ctx);
            app.play_frame(&ctx);
            if app.slots[0]
                .pixels
                .as_ref()
                .is_some_and(|p| p.get_pixel(0, 0).0 == [0, 0, 255, 255])
            {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(4));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.playback.active());
        app.compare(vec![fixture("gif"), fixture("apng")]);
        assert!(!app.playback.active());
    }
}
