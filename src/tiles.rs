//! Bound both resident tiles and outstanding uploads. Schedule only the source
//! rectangles intersecting the visible clip (and the texel under the picker).
use super::*;
use egui::{vec2, Painter, Pos2, Rect, TextureId};
use std::collections::{HashMap, HashSet};

const EDGE: u32 = 512;
const IN_FLIGHT: usize = 6;
type Key = (u64, u32, u32);

struct Tile {
    pixels: Arc<image::RgbaImage>,
    texture: TextureHandle,
    last: u64,
    transparent: bool,
}
struct Need {
    key: Key,
    source: Arc<large::Source>,
    channel: ChannelMode,
    priority: f32,
}

pub struct Tiles {
    loaded: HashMap<Key, Tile>,
    pending: HashMap<u64, Key>,
    failed: HashMap<Key, String>,
    needs: Vec<Need>,
    frame: u64,
    capacity: usize,
}

impl Default for Tiles {
    fn default() -> Self {
        Self {
            loaded: HashMap::new(),
            pending: HashMap::new(),
            failed: HashMap::new(),
            needs: vec![],
            frame: 0,
            capacity: capacity(),
        }
    }
}
fn capacity() -> usize {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut mem = MEMORYSTATUSEX::default();
    mem.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: an initialized, correctly sized MEMORYSTATUSEX is provided.
    if unsafe { GlobalMemoryStatusEx(&mut mem) } != 0 {
        return ((mem.ullAvailPhys / (48 * 1024 * 1024)) as usize).clamp(16, 192);
    }
    48
}

impl Tiles {
    pub fn clear(&mut self, loader: &Loader) {
        for id in self.pending.keys() {
            loader.cancel(*id);
        }
        *self = Self::default();
    }
    pub fn remove(&mut self, loader: &Loader, rev: u64) {
        self.loaded.retain(|key, _| key.0 != rev);
        self.failed.retain(|key, _| key.0 != rev);
        self.pending.retain(|&id, key| {
            if key.0 == rev {
                loader.cancel(id);
                false
            } else {
                true
            }
        });
    }
    pub fn trim(&mut self) {
        self.capacity = capacity();
    }
    pub fn receive(&mut self, ctx: &Context, id: u64, result: Result<loader::Prepared, String>) {
        let Some(key) = self.pending.remove(&id) else {
            return;
        };
        match result {
            Ok(p) => {
                let texture =
                    ctx.load_texture(format!("tile-{id}"), p.colors, TextureOptions::LINEAR);
                self.loaded.insert(
                    key,
                    Tile {
                        pixels: p.pixels,
                        texture,
                        last: self.frame,
                        transparent: p.transparent,
                    },
                );
            }
            Err(e) => {
                self.failed.insert(key, e);
            }
        }
    }

    pub fn error(&self, slot: &Slot) -> Option<&str> {
        self.failed
            .iter()
            .find(|(k, _)| k.0 == slot.revision)
            .map(|(_, e)| e.as_str())
    }

    pub fn sample(&mut self, s: &Slot, x: u32, y: u32) -> Option<[u8; 4]> {
        if s.request.is_some() {
            return None;
        }
        if let Some(source) = &s.source {
            let key = (s.revision, x / EDGE * EDGE, y / EDGE * EDGE);
            self.needs.push(Need {
                key,
                source: source.clone(),
                channel: s.channel,
                priority: -1.,
            });
            let t = self.loaded.get(&key)?;
            Some(t.pixels.get_pixel_checked(x - key.1, y - key.2)?.0)
        } else {
            Some(s.pixels.as_ref()?.get_pixel_checked(x, y)?.0)
        }
    }

    pub fn paint(
        &mut self,
        p: &Painter,
        s: &Slot,
        canvas: Rect,
        view: View,
        full: Rect,
        checker: TextureId,
    ) {
        let Some(image) = &s.image else {
            return;
        };
        let visible = full.intersect(canvas).intersect(p.clip_rect());
        if !visible.is_positive() {
            return;
        }
        view.paint(p, canvas, full, image, s.transparent.then_some(checker));
        let Some(source) = &s.source else {
            return;
        };
        if s.request.is_some() {
            return;
        }
        let size = s.size();
        let uv = Rect::from_two_pos(view.uv_at(full, visible.min), view.uv_at(full, visible.max));
        let start = uv.min.to_vec2() * size;
        let end = uv.max.to_vec2() * size;
        let (w, h) = s.dimensions;
        let (x0, y0) = (start.x.max(0.) as u32 / EDGE, start.y.max(0.) as u32 / EDGE);
        let x1 = (end.x.ceil() as u32).min(w).div_ceil(EDGE);
        let y1 = (end.y.ceil() as u32).min(h).div_ceil(EDGE);
        let count = x1.saturating_sub(x0) as u64 * y1.saturating_sub(y0) as u64;
        let preview_scale = (image.size_vec2() / size).min_elem();
        let display_scale =
            (visible.size() * p.pixels_per_point()).max_elem() / (end - start).max_elem();
        // Keep overview rendering bounded even when the visible range spans
        // millions of tiles. The picker may still request one exact source tile.
        if display_scale < preview_scale * 0.98 || count > self.capacity as u64 {
            return;
        }
        for ty in y0..y1 {
            for tx in x0..x1 {
                let (x, y) = (tx * EDGE, ty * EDGE);
                let min = vec2(x as f32, y as f32);
                let max = vec2(
                    x.saturating_add(EDGE).min(w) as f32,
                    y.saturating_add(EDGE).min(h) as f32,
                );
                let rect = Rect::from_two_pos(
                    view.screen_at(full, min / size),
                    view.screen_at(full, max / size),
                );
                let key = (s.revision, x, y);
                self.needs.push(Need {
                    key,
                    source: source.clone(),
                    channel: s.channel,
                    priority: rect.center().distance_sq(visible.center())
                        / visible.size().length_sq(),
                });
                if let Some(t) = self.loaded.get_mut(&key) {
                    t.last = self.frame;
                    // Overwrite the overview, including transparent pixels.
                    view.paint(
                        p,
                        canvas,
                        rect,
                        &t.texture,
                        t.transparent.then_some(checker),
                    );
                }
            }
        }
    }

    pub fn finish(&mut self, loader: &Loader, next_id: &mut u64) {
        self.needs.sort_by(|a, b| a.priority.total_cmp(&b.priority));
        let mut wanted = HashSet::new();
        self.needs
            .retain(|n| wanted.len() < self.capacity && wanted.insert(n.key));
        self.pending.retain(|&id, k| {
            if wanted.contains(k) {
                true
            } else {
                loader.cancel(id);
                false
            }
        });
        self.failed.retain(|k, _| wanted.contains(k));
        for n in self.needs.drain(..) {
            if self.pending.len() >= IN_FLIGHT {
                break;
            }
            if self.loaded.contains_key(&n.key)
                || self.failed.contains_key(&n.key)
                || self.pending.values().any(|k| *k == n.key)
            {
                continue;
            }
            let (_, x, y) = n.key;
            let (w, h) = n.source.dimensions();
            if x >= w || y >= h {
                continue;
            }
            *next_id += 1;
            loader.tile(
                *next_id,
                n.source,
                [x, y, EDGE.min(w - x), EDGE.min(h - y)],
                n.channel,
            );
            self.pending.insert(*next_id, n.key);
        }
        while self.loaded.len() > self.capacity {
            let key = self
                .loaded
                .iter()
                .min_by_key(|(k, t)| (wanted.contains(*k), t.last))
                .map(|(k, _)| *k)
                .unwrap();
            self.loaded.remove(&key);
        }
        self.frame += 1;
    }
}

pub fn pixel(view: View, full: Rect, pos: Pos2, size: egui::Vec2) -> Option<(u32, u32)> {
    if !full.is_positive() || !full.contains(pos) || size.min_elem() < 1. {
        return None;
    }
    let v = view.uv_at(full, pos).to_vec2() * size;
    Some((
        (v.x as u32).min(size.x as u32 - 1),
        (v.y as u32).min(size.y as u32 - 1),
    ))
}
