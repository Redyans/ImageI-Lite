#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod animation;
mod asset;
mod camera;
mod compare;
mod embedded;
mod formats;
mod integration;
mod large;
mod loader;
mod office;
mod platform;
mod preview;
mod settings;
mod shell;
mod textures;
mod tiles;
mod video;
mod wic;
use compare::{Comparison, Mode};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};
use tiles::Tiles;
#[cfg(test)]
mod tests;
mod ui;
mod viewport;
use egui::{Context, TextureHandle, TextureOptions};
use loader::{Event, Loader};
use std::{
    path::{Path, PathBuf},
    process::Command,
};
use viewport::View;
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

const MAX_COMPARE: usize = 9;
const PROG_ID: &str = "ImageILite.File";
const APP_NAME: &str = "Image I Lite";
const APP_USER_MODEL_ID: &str = "Redyans.ImageILite";
const IMAGE_EXTENSIONS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".ico", ".tif", ".tiff", ".tga", ".hdr",
    ".dds", ".psd", ".jxl", ".jxr", ".apng", ".qoi", ".ktx", ".ktx2", ".pvr", ".astc", ".cr2",
    ".cr3", ".nef", ".arw", ".dng", ".raf",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChannelMode {
    Rgba,
    Rgb,
    Red,
    Green,
    Blue,
    Alpha,
}

impl Default for ChannelMode {
    fn default() -> Self {
        Self::Rgba
    }
}
impl ChannelMode {
    const ALL: [Self; 6] = [
        Self::Rgba,
        Self::Rgb,
        Self::Red,
        Self::Green,
        Self::Blue,
        Self::Alpha,
    ];
    fn label(self) -> &'static str {
        match self {
            Self::Rgba => "RGBA",
            Self::Rgb => "RGB",
            Self::Red => "R",
            Self::Green => "G",
            Self::Blue => "B",
            Self::Alpha => "A",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayoutMode {
    Auto,
    Row,
    Columns(usize),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SettingsPage {
    #[default]
    General,
    Appearance,
    Startup,
    Viewer,
    Shell,
    Quick,
}

#[derive(Default)]
struct Slot {
    path: Option<PathBuf>,
    request: Option<u64>,
    image: Option<TextureHandle>,
    transparent: bool,
    pixels: Option<Arc<image::RgbaImage>>,
    source: Option<Arc<large::Source>>,
    dimensions: (u32, u32),
    revision: u64,
    view: View,
    channel: ChannelMode,
    error: Option<String>,
}

struct ThumbnailTexture {
    path: PathBuf,
    texture: TextureHandle,
    bytes: usize,
}

const THUMBNAIL_TEXTURE_BYTES: usize = 8 << 20;
const THUMBNAIL_TEXTURE_ITEMS: usize = 128;

impl Slot {
    fn size(&self) -> egui::Vec2 {
        if self.dimensions.0 > 0 {
            egui::vec2(self.dimensions.0 as f32, self.dimensions.1 as f32)
        } else {
            self.image
                .as_ref()
                .map_or(egui::Vec2::ZERO, TextureHandle::size_vec2)
        }
    }
    fn upload(&mut self, ctx: &Context, id: u64, p: loader::Prepared) {
        self.transparent = p.transparent;
        self.dimensions = p.dimensions;
        self.source = p.source;
        self.pixels = Some(p.pixels);
        self.revision = id;
        self.image =
            Some(ctx.load_texture(format!("image-{id}"), p.colors, TextureOptions::LINEAR));
    }

    fn name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

struct ImageApp {
    loader: Loader,
    playback: animation::Player,
    max_side: usize,
    next_id: u64,
    scan: Option<u64>,
    files: Vec<PathBuf>,
    current: Option<usize>,
    slots: Vec<Slot>,
    selected: usize,
    layout: LayoutMode,
    sync: bool,
    checker: TextureHandle,
    drag: Option<ui::Drag>,
    notice: String,
    last_single: Option<PathBuf>,
    startup: Vec<PathBuf>,
    tiles: Tiles,
    compare_ui: Comparison,
    picker: bool,
    last_trim: Instant,
    copied: Option<(String, Instant)>,
    pending_sample: Option<(u64, u32, u32)>,
    previous: Option<(TextureHandle, View, egui::Vec2, bool)>,
    startup_status: Option<Result<platform::startup::State, String>>,
    settings: settings::Store,
    light_theme: bool,
    settings_open: bool,
    settings_page: SettingsPage,
    panel: integration::Panel,
    about_open: bool,
    thumbnail_center: Option<usize>,
    thumbnail_window: Vec<usize>,
    thumbnail_requests: HashMap<PathBuf, u64>,
    thumbnail_failures: HashSet<PathBuf>,
    thumbnail_textures: VecDeque<ThumbnailTexture>,
    thumbnail_texture_bytes: usize,
}

impl ImageApp {
    #[cfg(test)]
    fn new(ctx: &Context, paths: Vec<PathBuf>) -> Self {
        let isolated = std::env::temp_dir().join(format!(
            "imagei-test-{}-{:?}.json",
            std::process::id(),
            std::thread::current().id()
        ));
        Self::with_settings(ctx, paths, settings::Store::isolated(isolated))
    }

    fn with_settings(ctx: &Context, paths: Vec<PathBuf>, settings: settings::Store) -> Self {
        let light_theme = settings.is_light();
        ui::configure_style(ctx, light_theme);
        let mut app = Self {
            loader: Loader::new(ctx),
            playback: animation::Player::default(),
            max_side: ctx.input(|i| i.max_texture_side),
            next_id: 0,
            scan: None,
            files: vec![],
            current: None,
            slots: vec![Slot::default()],
            selected: 0,
            layout: LayoutMode::Auto,
            sync: true,
            checker: viewport::checker_texture(ctx),
            drag: None,
            notice: String::new(),
            last_single: None,
            startup: Vec::new(),
            tiles: Tiles::default(),
            compare_ui: Comparison::default(),
            picker: false,
            last_trim: Instant::now(),
            copied: None,
            pending_sample: None,
            previous: None,
            startup_status: None,
            settings,
            light_theme,
            settings_open: false,
            settings_page: SettingsPage::General,
            panel: integration::Panel::default(),
            about_open: false,
            thumbnail_center: None,
            thumbnail_window: Vec::new(),
            thumbnail_requests: HashMap::new(),
            thumbnail_failures: HashSet::new(),
            thumbnail_textures: VecDeque::new(),
            thumbnail_texture_bytes: 0,
        };
        app.notice = app.settings.notice.clone().unwrap_or_default();
        if platform::startup::status() == Ok(platform::startup::State::Stale) {
            app.notice = if app.notice.is_empty() {
                "开机启动仍指向旧路径，请在「设置」中修复或关闭".into()
            } else {
                format!("{}；开机启动路径已变更", app.notice)
            };
        }
        if !paths.is_empty() {
            app.drop_paths(paths, None);
        }
        app
    }

    fn set_theme(&mut self, ctx: &Context, mode: settings::ThemeMode) {
        match self.settings.set_theme(mode) {
            Ok(()) => {
                self.notice = self.settings.notice.clone().unwrap_or_default();
                if preview::running() {
                    self.panel.submit(ctx, integration::Action::Restart);
                }
                let light = self.settings.is_light();
                if light != self.light_theme {
                    self.light_theme = light;
                    ui::configure_style(ctx, light);
                    self.checker = viewport::checker_texture(ctx);
                }
            }
            Err(error) => {
                self.notice = format!("主题已临时切换，但未能保存 · {error}");
                let light = self.settings.is_light();
                if light != self.light_theme {
                    self.light_theme = light;
                    ui::configure_style(ctx, light);
                    self.checker = viewport::checker_texture(ctx);
                }
            }
        }
    }

    fn comparing(&self) -> bool {
        self.slots.len() > 1
    }

    fn thumbnail_strip_enabled(&self) -> bool {
        self.settings.thumbnail_strip && !self.comparing() && self.files.len() > 1
    }
    fn active(&self) -> &Slot {
        &self.slots[self.selected]
    }
    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn reset_slots(&mut self, count: usize) {
        self.playback.stop();
        assert!((1..=MAX_COMPARE).contains(&count));
        if let Some(id) = self.scan.take() {
            self.loader.cancel(id);
        }
        self.clear_thumbnails();
        for slot in &self.slots {
            if let Some(id) = slot.request {
                self.loader.cancel(id);
            }
        }
        self.previous = None;
        self.loader.prefetch(vec![]);
        self.clear_difference();
        self.compare_ui = Comparison::default();
        self.tiles.clear(&self.loader);
        self.pending_sample = None;
        self.slots = (0..count).map(|_| Slot::default()).collect();
        self.files.clear();
        self.current = None;
        self.selected = 0;
        self.drag = None;
        self.notice.clear();
    }

    fn request(&mut self, index: usize) {
        self.playback.stop();
        let Some(path) = self.slots[index].path.clone() else {
            return;
        };
        self.clear_difference();
        self.tiles.remove(&self.loader, self.slots[index].revision);
        let id = self.id();
        let slot = &mut self.slots[index];
        if let Some(old) = slot.request.replace(id) {
            self.loader.cancel(old);
        }
        slot.error = None;
        // Invalidate both halves of a preempted request, even if its result
        // is already queued. The next layout will resubmit it if still visible.
        if let Some(old) = self.thumbnail_requests.remove(&path) {
            self.loader.cancel(old);
            self.thumbnail_window.clear();
        }
        self.loader.load(id, path, slot.channel, self.max_side);
    }

    fn replace(&mut self, index: usize, path: Option<PathBuf>) {
        if let Some(old) = self.slots[index].request.take() {
            self.loader.cancel(old);
        }
        self.clear_difference();
        self.tiles.remove(&self.loader, self.slots[index].revision);
        self.pending_sample = None;
        let slot = &mut self.slots[index];
        slot.pixels = None;
        slot.source = None;
        slot.dimensions = (0, 0);
        slot.image = None;
        slot.transparent = false;
        slot.path = path;
        slot.error = None;
        if self.drag.is_some() {
            self.drag = None;
        }
        self.notice.clear();
        self.request(index);
    }

    fn open(&mut self, path: PathBuf, folder: bool) {
        self.reset_slots(1);
        let dir = if folder {
            self.last_single = None;
            path
        } else {
            let parent = path.parent().unwrap_or(Path::new(".")).to_owned();
            self.last_single = Some(path.clone());
            self.replace(0, Some(path));
            parent
        };
        let id = self.id();
        self.scan = Some(id);
        self.loader.scan(
            id,
            if dir.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                dir
            },
        );
    }

    fn navigate(&mut self, delta: isize) {
        if self.comparing() || self.files.is_empty() {
            return;
        }
        let index = (self.current.unwrap_or(0) as isize + delta)
            .rem_euclid(self.files.len() as isize) as usize;
        self.show_file(index, delta);
    }

    fn select_file(&mut self, index: usize) {
        if self.comparing() || self.files.is_empty() || index >= self.files.len() {
            return;
        }
        let current = self.current.unwrap_or(index);
        let forward = (index + self.files.len() - current) % self.files.len();
        let backward = (current + self.files.len() - index) % self.files.len();
        self.show_file(index, if forward <= backward { 1 } else { -1 });
    }

    fn show_file(&mut self, index: usize, direction: isize) {
        if index >= self.files.len() {
            return;
        }
        self.thumbnail_center = None;
        let path = self.files[index].clone();
        if self.current == Some(index) && self.slots[0].path.as_ref() == Some(&path) {
            return;
        }
        self.current = Some(index);
        self.last_single = Some(path.clone());
        if let Some(image) = self.slots[0].image.as_ref() {
            self.previous = Some((
                image.clone(),
                self.slots[0].view,
                self.slots[0].size(),
                self.slots[0].transparent,
            ));
        }
        self.slots[0].view = View::default();
        self.replace(0, Some(path));
        self.prefetch(direction);
    }

    fn hide_thumbnails(&mut self) {
        // Hover is transient. Stop work outside the visible window, but keep
        // the bounded textures warm for the next pointer entry.
        for (_, id) in self.thumbnail_requests.drain() {
            self.loader.cancel(id);
        }
        self.thumbnail_center = None;
        self.thumbnail_window.clear();
        self.thumbnail_failures.clear();
    }

    fn clear_thumbnails(&mut self) {
        self.hide_thumbnails();
        self.thumbnail_textures.clear();
        self.thumbnail_texture_bytes = 0;
    }

    fn sync_thumbnail_requests(&mut self, indices: &[usize]) {
        if self.thumbnail_window == indices {
            return;
        }
        self.thumbnail_window.clear();
        self.thumbnail_window.extend_from_slice(indices);
        let desired: HashSet<_> = indices.iter().map(|&i| &self.files[i]).collect();
        self.thumbnail_failures.retain(|p| desired.contains(p));
        self.thumbnail_requests.retain(|path, &mut id| {
            if desired.contains(path) {
                true
            } else {
                self.loader.cancel(id);
                false
            }
        });
        for &index in indices {
            let path = &self.files[index];
            if self.thumbnail_failures.contains(path)
                || self.thumbnail_requests.contains_key(path)
                || self
                    .thumbnail_textures
                    .iter()
                    .any(|thumb| &thumb.path == path)
            {
                continue;
            }
            let path = path.clone();
            let id = self.id();
            self.thumbnail_requests.insert(path.clone(), id);
            self.loader.thumbnail(id, path);
        }
    }

    fn cache_thumbnail(
        &mut self,
        ctx: &Context,
        id: u64,
        path: PathBuf,
        pixels: Arc<image::RgbaImage>,
    ) {
        let bytes = pixels.as_raw().len();
        let colors = egui::ColorImage::from_rgba_unmultiplied(
            [pixels.width() as usize, pixels.height() as usize],
            pixels.as_raw(),
        );
        let texture = ctx.load_texture(format!("thumbnail-{id}"), colors, TextureOptions::LINEAR);
        if let Some(index) = self
            .thumbnail_textures
            .iter()
            .position(|thumbnail| thumbnail.path == path)
        {
            if let Some(old) = self.thumbnail_textures.remove(index) {
                self.thumbnail_texture_bytes =
                    self.thumbnail_texture_bytes.saturating_sub(old.bytes);
            }
        }
        self.thumbnail_texture_bytes += bytes;
        self.thumbnail_textures.push_front(ThumbnailTexture {
            path,
            texture,
            bytes,
        });
        while self.thumbnail_texture_bytes > THUMBNAIL_TEXTURE_BYTES
            || self.thumbnail_textures.len() > THUMBNAIL_TEXTURE_ITEMS
        {
            let Some(old) = self.thumbnail_textures.pop_back() else {
                break;
            };
            self.thumbnail_texture_bytes = self.thumbnail_texture_bytes.saturating_sub(old.bytes);
        }
    }

    fn thumbnail_texture(&mut self, file: usize) -> Option<TextureHandle> {
        let path = self.files[file].as_path();
        let index = self
            .thumbnail_textures
            .iter()
            .position(|thumbnail| thumbnail.path == path)?;
        let thumbnail = self.thumbnail_textures.remove(index)?;
        let texture = thumbnail.texture.clone();
        self.thumbnail_textures.push_front(thumbnail);
        Some(texture)
    }

    fn set_thumbnail_strip(&mut self, shown: bool) {
        self.notice = match self.settings.set_thumbnail_strip(shown) {
            Ok(()) => self.settings.notice.clone().unwrap_or_default(),
            Err(error) => format!("缩略图栏设置暂未保存 · {error}"),
        };
        if !shown {
            self.clear_thumbnails();
        }
    }

    fn neighbors(&self, delta: isize) -> Vec<PathBuf> {
        let Some(index) = self.current else {
            return vec![];
        };
        let n = self.files.len() as isize;
        if n < 2 {
            return vec![];
        }
        let direction = if delta < 0 { -1 } else { 1 };
        let mut paths = Vec::with_capacity(4);
        for step in [direction, 2 * direction, -direction, -2 * direction] {
            let i = (index as isize + step).rem_euclid(n) as usize;
            if i != index && !paths.contains(&self.files[i]) {
                paths.push(self.files[i].clone());
            }
        }
        paths
    }
    fn prefetch(&self, delta: isize) {
        self.loader.prefetch(self.neighbors(delta));
    }

    fn poll(&mut self, ctx: &Context) {
        // A burst of finished decodes must not upload all nine images in one frame.
        while let Some(event) = self.loader.poll() {
            ctx.request_repaint();
            match event {
                Event::List(id, result) if self.scan == Some(id) => {
                    self.scan = None;
                    match result {
                        Ok(files) if !files.is_empty() => {
                            self.files = files;
                            if let Some(path) = &self.slots[0].path {
                                self.current = self.files.iter().position(|x| {
                                    x == path
                                        || x.as_os_str().eq_ignore_ascii_case(path.as_os_str())
                                });
                                if self.current.is_none() {
                                    self.files.insert(0, path.clone());
                                    self.current = Some(0);
                                }
                                self.prefetch(1);
                            } else {
                                self.navigate(0);
                            }
                        }
                        Ok(_) if self.slots[0].path.is_none() => {
                            self.notice = "文件夹中没有可预览的图片".into()
                        }
                        Err(e) => self.notice = format!("无法读取文件夹 · {e}"),
                        _ => {}
                    }
                }
                Event::Preview(id, p) => {
                    if let Some(slot) = self.slots.iter_mut().find(|s| s.request == Some(id)) {
                        slot.upload(ctx, id, p);
                        self.previous = None;
                        break;
                    }
                }
                Event::Tile(id, result) => {
                    if self.compare_ui.diff.request == Some(id) {
                        let slot = &mut self.compare_ui.diff;
                        slot.request = None;
                        match result {
                            Ok(p) => {
                                let source = slot.source.take();
                                slot.upload(ctx, id, p);
                                if let Some(src) = source {
                                    slot.dimensions = src.dimensions();
                                    slot.source = Some(src);
                                }
                            }
                            Err(e) => slot.error = Some(e),
                        }
                    } else {
                        self.tiles.receive(ctx, id, result);
                    }
                    break;
                }
                Event::Thumbnail(id, path, result) => {
                    if self.thumbnail_requests.get(&path) != Some(&id) {
                        continue;
                    }
                    self.thumbnail_requests.remove(&path);
                    match result {
                        Ok(image) => self.cache_thumbnail(ctx, id, path, image),
                        Err(error) if error != "已取消" => {
                            self.thumbnail_failures.insert(path);
                        }
                        Err(_) => self.thumbnail_window.clear(),
                    }
                    break;
                }
                Event::Image(id, result) => {
                    let single = !self.comparing();
                    let Some(slot) = self.slots.iter_mut().find(|s| s.request == Some(id)) else {
                        continue;
                    };
                    self.previous = None;
                    slot.request = None;
                    match result {
                        Ok(p) => {
                            if single && p.source.is_none() {
                                if let Some(path) = slot.path.as_deref() {
                                    self.playback.start(ctx, path, slot.channel);
                                }
                            }
                            slot.upload(ctx, id, p)
                        }
                        Err(e) => {
                            slot.error = Some(e);
                            slot.image = None;
                            slot.pixels = None;
                            slot.source = None;
                        }
                    }
                    break;
                }
                _ => {}
            }
        }
    }

    fn play_frame(&mut self, ctx: &Context) {
        if self.comparing() {
            self.playback.stop();
            return;
        }
        if let Some(frame) = self.playback.poll(ctx) {
            let slot = &mut self.slots[0];
            if slot.dimensions != frame.dimensions
                || slot.request.is_some()
                || slot.source.is_some()
            {
                self.playback.stop();
                return;
            }
            if let Some(texture) = &mut slot.image {
                texture.set(frame.colors, TextureOptions::LINEAR);
                slot.pixels = Some(frame.pixels);
                slot.transparent = frame.transparent;
            }
        }
    }

    fn compare(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        self.reset_slots(paths.len().clamp(2, MAX_COMPARE));
        self.add(paths, None);
    }

    // A targeted drop replaces just its first cell. Further files fill vacant
    // cells in reading order, wrapping once, then extend the grid if possible.
    fn add(&mut self, paths: Vec<PathBuf>, target: Option<usize>) {
        let mut target = target.filter(|i| *i < self.slots.len());
        let mut cursor = target.unwrap_or(0);
        let mut first = None;
        for path in paths {
            let n = self.slots.len();
            let index = target.take().or_else(|| {
                (0..n)
                    .map(|offset| (cursor + offset) % n)
                    .find(|&i| self.slots[i].path.is_none())
            });
            let i = match index {
                Some(i) => i,
                None if n < MAX_COMPARE => {
                    let mut slot = Slot::default();
                    if self.sync {
                        slot.view = self.active().view;
                        slot.channel = self.active().channel;
                    }
                    self.slots.push(slot);
                    n
                }
                _ => {
                    self.notice = "最多对比 9 张，剩余图片未添加".into();
                    break;
                }
            };
            first.get_or_insert(i);
            self.replace(i, Some(path));
            cursor = i + 1;
        }
        if self.comparing() && !self.files.is_empty() {
            self.clear_thumbnails();
            self.loader.prefetch(Vec::new());
        }
        if let Some(index) = first {
            self.selected = index;
        }
    }

    fn drop_paths(&mut self, mut paths: Vec<PathBuf>, target: Option<usize>) {
        if paths.len() == 1 && !is_supported(&paths[0]) && paths[0].is_dir() {
            self.open(paths.remove(0), true);
            return;
        }
        paths.retain(|p| is_supported(p));
        if paths.is_empty() {
            self.notice = "请选择支持的图片格式".into();
        } else if self.comparing() {
            self.add(paths, target.or(Some(self.selected)));
        } else if paths.len() > 1 {
            self.compare(paths);
        } else {
            self.open(paths.remove(0), false);
        }
    }

    fn clear_selected(&mut self) {
        if self.comparing() {
            self.set_mode(Mode::Grid);
            self.replace(self.selected, None);
        }
    }

    fn leave_compare(&mut self) {
        if !self.comparing() {
            return;
        }
        let chosen = self
            .active()
            .path
            .clone()
            .or_else(|| self.slots.iter().find_map(|s| s.path.clone()))
            .or_else(|| self.last_single.clone());
        if let Some(path) = chosen {
            self.open(path, false);
        } else {
            self.reset_slots(1);
        }
    }

    fn apply_view(&mut self, action: impl FnOnce(&mut View)) {
        if self.compare_ui.mode != Mode::Grid {
            action(&mut self.compare_ui.view);
            return;
        }
        let mut view = self.active().view;
        action(&mut view);
        for (i, slot) in self.slots.iter_mut().enumerate() {
            if self.sync || i == self.selected {
                slot.view = view;
            }
        }
    }

    fn set_channel(&mut self, channel: ChannelMode) {
        for i in 0..self.slots.len() {
            let apply = if self.compare_ui.mode != Mode::Grid && !self.sync {
                self.compare_ui.pair.contains(&i)
            } else {
                self.sync || i == self.selected
            };
            if apply && self.slots[i].channel != channel {
                self.slots[i].channel = channel;
                self.request(i);
            }
        }
    }

    fn toggle_sync(&mut self) {
        self.sync = !self.sync;
        if self.sync {
            self.set_mode(Mode::Grid);
            self.apply_view(|_| {});
            self.set_channel(self.active().channel);
        }
    }
}

fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .map(|value| {
            IMAGE_EXTENSIONS
                .iter()
                .any(|extension| extension[1..].eq_ignore_ascii_case(value))
        })
        .unwrap_or(false)
}

fn register_associations() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let exe_text = exe.to_string_lossy().replace('"', "");
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let base = "Software\\Classes\\";
    let (progid, _) = hkcu
        .create_subkey(format!("{}{}", base, PROG_ID))
        .map_err(|error| error.to_string())?;
    progid
        .set_value("", &"Image I Lite Image")
        .map_err(|error| error.to_string())?;
    let (icon, _) = progid
        .create_subkey("DefaultIcon")
        .map_err(|error| error.to_string())?;
    icon.set_value("", &format!("{},0", exe_text))
        .map_err(|error| error.to_string())?;
    let (command, _) = progid
        .create_subkey("shell\\open\\command")
        .map_err(|error| error.to_string())?;
    command
        .set_value("", &format!("\"{}\" \"%1\"", exe_text))
        .map_err(|error| error.to_string())?;
    for extension in IMAGE_EXTENSIONS {
        let (key, _) = hkcu
            .create_subkey(format!("{}{}\\OpenWithProgids", base, extension))
            .map_err(|error| error.to_string())?;
        key.set_value(PROG_ID, &"")
            .map_err(|error| error.to_string())?;
    }
    let (capabilities, _) = hkcu
        .create_subkey("Software\\ImageILite\\Capabilities")
        .map_err(|error| error.to_string())?;
    capabilities
        .set_value("ApplicationName", &APP_NAME)
        .map_err(|error| error.to_string())?;
    capabilities
        .set_value("ApplicationDescription", &"离线看图与多图对比")
        .map_err(|error| error.to_string())?;
    let (associations, _) = capabilities
        .create_subkey("FileAssociations")
        .map_err(|error| error.to_string())?;
    for extension in IMAGE_EXTENSIONS {
        associations
            .set_value(*extension, &PROG_ID)
            .map_err(|error| error.to_string())?;
    }
    let (registered, _) = hkcu
        .create_subkey("Software\\RegisteredApplications")
        .map_err(|error| error.to_string())?;
    registered
        .set_value(APP_NAME, &"Software\\ImageILite\\Capabilities")
        .map_err(|error| error.to_string())?;
    notify_associations_changed();
    Ok(())
}

fn unregister_associations() -> Result<(), String> {
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let _ = hkcu.delete_subkey_all(format!("Software\\Classes\\{}", PROG_ID));
    let _ = hkcu.delete_subkey_all("Software\\ImageILite\\Capabilities");
    if let Ok(registered) =
        hkcu.open_subkey_with_flags("Software\\RegisteredApplications", winreg::enums::KEY_WRITE)
    {
        let _ = registered.delete_value(APP_NAME);
    }
    for extension in IMAGE_EXTENSIONS {
        if let Ok(key) = hkcu.open_subkey_with_flags(
            format!("Software\\Classes\\{}\\OpenWithProgids", extension),
            winreg::enums::KEY_WRITE,
        ) {
            let _ = key.delete_value(PROG_ID);
        }
    }
    notify_associations_changed();
    Ok(())
}

fn notify_associations_changed() {
    unsafe {
        windows_sys::Win32::UI::Shell::SHChangeNotify(
            0x0800_0000,
            0x0000,
            std::ptr::null(),
            std::ptr::null(),
        );
    }
}

fn open_default_apps_settings() {
    let _ = Command::new("explorer.exe")
        .arg("ms-settings:defaultapps")
        .spawn();
}

fn application_icon() -> egui::IconData {
    let png = image::load_from_memory_with_format(
        include_bytes!("../assets/imagei.png"),
        image::ImageFormat::Png,
    )
    .expect("embedded application icon is valid")
    .into_rgba8();
    egui::IconData {
        width: png.width(),
        height: png.height(),
        rgba: png.into_raw(),
    }
}

fn set_application_identity() -> Result<(), String> {
    let id: Vec<u16> = APP_USER_MODEL_ID.encode_utf16().chain(Some(0)).collect();
    // SAFETY: id is a stable, NUL-terminated UTF-16 application identifier.
    let result = unsafe {
        windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(id.as_ptr())
    };
    if result < 0 {
        Err(format!(
            "设置 Windows 应用标识失败 · HRESULT {result:#010x}"
        ))
    } else {
        Ok(())
    }
}

fn startup_message(message: &str) {
    let _ = rfd::MessageDialog::new()
        .set_title(APP_NAME)
        .set_description(message)
        .set_buttons(rfd::MessageButtons::Ok)
        .show();
}

fn main() -> eframe::Result {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    if preview::dispatch(&args) {
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--register") {
        let _ = register_associations();
        open_default_apps_settings();
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--unregister") {
        let _ = unregister_associations();
        return Ok(());
    }
    if let Err(error) = set_application_identity() {
        startup_message(&error);
        return Ok(());
    }
    let _instance = match platform::instance::acquire() {
        Ok(platform::instance::ResultState::Primary(instance)) => instance,
        Ok(platform::instance::ResultState::AlreadyRunning) => {
            startup_message("Image I Lite 已经在运行。当前版本不会将新打开的图片转发到已有窗口。");
            return Ok(());
        }
        Err(error) => {
            startup_message(&format!("无法建立单实例保护 · {error}"));
            return Ok(());
        }
    };
    let settings = settings::Store::default();
    let initial_paths = args
        .into_iter()
        .filter(|arg| !arg.to_string_lossy().starts_with('-'))
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(application_icon())
            .with_inner_size([1200.0, 800.0])
            .with_min_inner_size([640.0, 420.0])
            .with_decorations(false),
        ..Default::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| {
            // The actual OpenGL texture limit arrives with the first frame.
            let mut app = ImageApp::with_settings(&cc.egui_ctx, Vec::new(), settings);
            app.startup = initial_paths;
            Ok(Box::new(app))
        }),
    )
}
