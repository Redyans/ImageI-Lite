//! A/B overlays use a common coordinate space anchored to A. Keep the grid
//! transforms untouched so returning to independently panned canvases is lossless.
use super::*;
use image::{Rgba, RgbaImage};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Grid,
    Blink,
    Wipe,
    Difference,
}

pub struct Comparison {
    pub mode: Mode,
    pub pair: [usize; 2],
    pub view: View,
    pub split: f32,
    pub sliding: bool,
    pub show_b: bool,
    pub gain: u8,
    pub diff: Slot,
}

impl Default for Comparison {
    fn default() -> Self {
        Self {
            mode: Mode::Grid,
            pair: [0, 1],
            view: View::default(),
            split: 0.5,
            sliding: false,
            show_b: false,
            gain: 4,
            diff: Slot::default(),
        }
    }
}

#[derive(Clone)]
struct Input {
    pixels: Arc<RgbaImage>,
    source: Option<Arc<large::Source>>,
}

impl Input {
    fn size(&self) -> (u32, u32) {
        self.source
            .as_ref()
            .map_or_else(|| self.pixels.dimensions(), |s| s.dimensions())
    }
    fn get(
        &self,
        rect: [u32; 4],
        cancel: &AtomicBool,
    ) -> Result<(Arc<RgbaImage>, u32, u32), String> {
        if let Some(s) = &self.source {
            Ok((Arc::new(s.region(rect, cancel)?), rect[0], rect[1]))
        } else {
            Ok((self.pixels.clone(), 0, 0))
        }
    }
}

pub struct Difference {
    inputs: [Input; 2],
    size: (u32, u32),
    gain: u8,
    channel: ChannelMode,
}

fn sample(x: u32, from: u32, to: u32) -> u32 {
    (((x as u64 * 2 + 1) * to as u64) / (2 * from as u64)).min((to - 1) as u64) as u32
}

fn intensity(a: [u8; 4], b: [u8; 4], channel: ChannelMode) -> u8 {
    let d = |i: usize| a[i].abs_diff(b[i]);
    match channel {
        ChannelMode::Red => d(0),
        ChannelMode::Green => d(1),
        ChannelMode::Blue => d(2),
        ChannelMode::Alpha => d(3),
        ChannelMode::Rgb => d(0).max(d(1)).max(d(2)),
        ChannelMode::Rgba => d(0).max(d(1)).max(d(2)).max(d(3)),
    }
}

impl Difference {
    pub fn dimensions(&self) -> (u32, u32) {
        self.size
    }

    pub fn region(&self, [x, y, w, h]: [u32; 4], cancel: &AtomicBool) -> Result<RgbaImage, String> {
        let (width, height) = self.size;
        if w == 0
            || h == 0
            || w > width.saturating_sub(x)
            || h > height.saturating_sub(y)
            || w as u64 * h as u64 > 16_000_000
        {
            return Err("差异区域尺寸无效".into());
        }
        let mut result = RgbaImage::new(w, h);

        for (index, input) in self.inputs.iter().enumerate() {
            let (iw, ih) = input.size();
            let sx = |i| sample(i, width, iw);
            let sy = |i| sample(i, height, ih);
            // Bound each temporary source rectangle even if B is much larger than A.
            let step_x = (1024u64 * width as u64 / iw as u64).clamp(1, w as u64) as u32;
            let step_y = (1024u64 * height as u64 / ih as u64).clamp(1, h as u64) as u32;
            for top in (y..y + h).step_by(step_y as usize) {
                for left in (x..x + w).step_by(step_x as usize) {
                    if cancel.load(Ordering::Relaxed) {
                        return Err("已取消".into());
                    }
                    let right = (left + step_x).min(x + w);
                    let bottom = (top + step_y).min(y + h);
                    let bounds = [
                        sx(left),
                        sy(top),
                        sx(right - 1) - sx(left) + 1,
                        sy(bottom - 1) - sy(top) + 1,
                    ];
                    let (pixels, ox, oy) = input.get(bounds, cancel)?;
                    for j in top..bottom {
                        for i in left..right {
                            let p = pixels.get_pixel(sx(i) - ox, sy(j) - oy).0;
                            if index == 0 {
                                result.put_pixel(i - x, j - y, Rgba(p));
                            } else {
                                let value =
                                    intensity(result.get_pixel(i - x, j - y).0, p, self.channel);
                                let v = value.saturating_mul(self.gain);
                                let color = if v == 0 {
                                    [14, 17, 22, 255]
                                } else {
                                    [90u8.saturating_add(v), v.saturating_sub(48), 32, 255]
                                };
                                result.put_pixel(i - x, j - y, Rgba(color));
                            }
                        }
                    }
                }
            }
        }
        Ok(result)
    }
}

impl ImageApp {
    pub fn clear_difference(&mut self) {
        let diff = std::mem::take(&mut self.compare_ui.diff);
        if let Some(id) = diff.request {
            self.loader.cancel(id);
        }
        self.tiles.remove(&self.loader, diff.revision);
    }

    pub fn pair_valid(&self) -> bool {
        let [a, b] = self.compare_ui.pair;
        a != b
            && [a, b]
                .iter()
                .all(|&i| self.slots.get(i).is_some_and(|s| s.path.is_some()))
    }

    pub fn set_mode(&mut self, mode: Mode) {
        if mode != Mode::Grid && !self.pair_valid() {
            let mut ids = self
                .slots
                .iter()
                .enumerate()
                .filter(|(_, s)| s.path.is_some())
                .map(|(i, _)| i);
            let (Some(a), Some(b)) = (ids.next(), ids.next()) else {
                self.notice = "请先打开至少两张图片".into();
                return;
            };
            self.compare_ui.pair = [a, b];
        }
        if mode != Mode::Difference {
            self.clear_difference();
        }
        let c = &mut self.compare_ui;
        if mode != Mode::Grid {
            self.selected = c.pair[0];
            if c.mode == Mode::Grid {
                c.view = self.slots[self.selected].view;
            }
        }
        c.mode = mode;
        c.show_b = false;
        c.sliding = false;
        self.drag = None;
        self.pending_sample = None;
        self.notice.clear();
    }

    pub fn choose_side(&mut self, side: usize) {
        let pair = &mut self.compare_ui.pair;
        if pair[1 - side] == self.selected {
            pair.swap(0, 1);
        }
        pair[side] = self.selected;
        if self
            .slots
            .get(pair[1 - side])
            .is_none_or(|s| s.path.is_none())
        {
            if let Some((index, _)) = self
                .slots
                .iter()
                .enumerate()
                .find(|(index, s)| *index != self.selected && s.path.is_some())
            {
                pair[1 - side] = index;
            }
        }
        self.clear_difference();
        self.notice = format!(
            "已指定画布 {} 为 {}",
            self.selected + 1,
            if side == 0 { "A" } else { "B" }
        );
    }

    pub fn ensure_diff(&mut self) {
        if self.compare_ui.mode != Mode::Difference || !self.pair_valid() {
            return;
        }
        let diff = &self.compare_ui.diff;
        if diff.image.is_some() || diff.request.is_some() || diff.error.is_some() {
            return;
        }
        let [a, b] = self.compare_ui.pair;
        let inputs = [a, b].map(|i| &self.slots[i]);
        if inputs
            .iter()
            .any(|s| s.request.is_some() || s.pixels.is_none())
        {
            return;
        }
        let inputs = inputs.map(|s| Input {
            pixels: s.pixels.clone().unwrap(),
            source: s.source.clone(),
        });
        let size = inputs[0].size();
        let gain = self.compare_ui.gain;
        let channel = self.slots[a].channel;
        let mut small = inputs.clone();
        let tiled = inputs.iter().any(|s| s.source.is_some())
            || u64::from(size.0) * u64::from(size.1) > 16_000_000;
        let (preview, source) = if tiled {
            for input in &mut small {
                input.source = None;
            }
            let factor = (1536.min(self.max_side) as f64 / size.0.max(size.1) as f64).min(1.);
            let preview = (
                (size.0 as f64 * factor).round().max(1.) as u32,
                (size.1 as f64 * factor).round().max(1.) as u32,
            );
            (
                preview,
                Some(Arc::new(large::Source::difference(Difference {
                    inputs,
                    size,
                    gain,
                    channel,
                }))),
            )
        } else {
            (size, None)
        };
        let id = self.id();
        let diff = &mut self.compare_ui.diff;
        diff.source = source;
        diff.request = Some(id);
        let source = Arc::new(large::Source::difference(Difference {
            inputs: small,
            size: preview,
            gain,
            channel,
        }));
        self.loader
            .tile(id, source, [0, 0, preview.0, preview.1], ChannelMode::Rgba);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_delta_including_alpha_and_normalized_coordinates() {
        let a = RgbaImage::from_pixel(4, 2, Rgba([40, 20, 10, 0]));
        let mut b = RgbaImage::from_pixel(2, 1, Rgba([40, 20, 10, 0]));
        b.put_pixel(1, 0, Rgba([40, 20, 10, 255]));
        let mut diff = Difference {
            inputs: [a, b].map(|p| Input {
                pixels: Arc::new(p),
                source: None,
            }),
            size: (4, 2),
            gain: 4,
            channel: ChannelMode::Rgba,
        };
        let cancel = AtomicBool::new(false);
        let out = diff.region([1, 1, 3, 1], &cancel).unwrap();
        assert_eq!(out.get_pixel(0, 0)[0], 14);
        assert_eq!(out.get_pixel(1, 0)[0], 255);
        diff.channel = ChannelMode::Rgb;
        assert_eq!(
            diff.region([3, 1, 1, 1], &cancel).unwrap().get_pixel(0, 0)[0],
            14
        );
        assert!(diff.region([4, 1, 1, 1], &cancel).is_err());
    }
}
