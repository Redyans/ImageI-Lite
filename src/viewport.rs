//! Viewport state is independent of the source texture. A copied view shares
//! the same relative focus across different image sizes and display densities.
use egui::{
    pos2, vec2, Color32, ColorImage, Mesh, Painter, Pos2, Rect, TextureHandle, TextureId,
    TextureOptions, Vec2,
};

const MAX_SCALE: f32 = 64.0;
const CHECKER_CELL: f32 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Zoom {
    // Relative zoom keeps different-resolution comparisons aligned when the
    // first wheel tick leaves fit mode. Original size uses physical pixels.
    Fit(f32),
    Pixels(f32),
}

impl Default for Zoom {
    fn default() -> Self {
        Self::Fit(1.0)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct View {
    zoom: Zoom,
    // Offset of the image center, measured in displayed image widths/heights.
    pan: Vec2,
    turns: u8,
    flip_x: bool,
    flip_y: bool,
}

impl View {
    fn oriented_size(&self, size: Vec2) -> Vec2 {
        if self.turns % 2 == 0 {
            size
        } else {
            vec2(size.y, size.x)
        }
    }

    fn fit_scale(&self, canvas: Rect, size: Vec2, ppp: f32) -> f32 {
        let ratio = canvas.size() * ppp / self.oriented_size(size);
        ratio.x.min(ratio.y).min(1.0)
    }

    pub fn scale(&self, canvas: Rect, size: Vec2, ppp: f32) -> f32 {
        match self.zoom {
            Zoom::Fit(factor) => (self.fit_scale(canvas, size, ppp) * factor).min(MAX_SCALE),
            Zoom::Pixels(scale) => scale,
        }
    }

    fn display_size(&self, canvas: Rect, size: Vec2, ppp: f32) -> Vec2 {
        self.oriented_size(size) * (self.scale(canvas, size, ppp) / ppp)
    }

    fn limited_pan(pan: Vec2, canvas: Rect, display: Vec2) -> Vec2 {
        // Keep a small draggable strip accessible after a fast drag or resize.
        let keep = display.min(canvas.size()).min(Vec2::splat(16.0));
        let limit = ((canvas.size() + display) * 0.5 - keep) / display;
        pan.clamp(-limit, limit)
    }

    pub fn rect(&self, canvas: Rect, size: Vec2, ppp: f32) -> Rect {
        if !canvas.is_positive() || size.x <= 0.0 || size.y <= 0.0 || ppp <= 0.0 {
            return Rect::NOTHING;
        }
        let display = self.display_size(canvas, size, ppp);
        let pan = Self::limited_pan(self.pan, canvas, display);
        Rect::from_center_size(canvas.center() + pan * display, display)
    }

    pub fn zoom_at(&mut self, factor: f32, pos: Pos2, canvas: Rect, size: Vec2, ppp: f32) {
        if !factor.is_finite() || factor <= 0.0 || factor == 1.0 {
            return;
        }
        let old = self.rect(canvas, size, ppp);
        if !old.is_positive() {
            return;
        }
        let anchor = (pos - old.center()) / old.size();
        let fit = self.fit_scale(canvas, size, ppp);
        let next = (self.scale(canvas, size, ppp) * factor).clamp(0.01_f32.min(fit), MAX_SCALE);
        self.zoom = match self.zoom {
            Zoom::Fit(_) => Zoom::Fit(next / fit),
            Zoom::Pixels(_) => Zoom::Pixels(next),
        };
        let display = self.display_size(canvas, size, ppp);
        self.pan = Self::limited_pan((pos - canvas.center()) / display - anchor, canvas, display);
    }

    pub fn pan_by(&mut self, delta: Vec2, canvas: Rect, size: Vec2, ppp: f32) {
        let rect = self.rect(canvas, size, ppp);
        if !rect.is_positive() {
            return;
        }
        let next = (rect.center() - canvas.center() + delta) / rect.size();
        self.pan = Self::limited_pan(next, canvas, rect.size());
    }

    pub fn rotate(&mut self, clockwise: bool) {
        let p = self.pan;
        self.pan = if clockwise {
            vec2(-p.y, p.x)
        } else {
            vec2(p.y, -p.x)
        };
        self.turns = (self.turns + if clockwise { 1 } else { 3 }) % 4;
    }

    pub fn flip(&mut self, horizontal: bool) {
        if horizontal {
            self.pan.x = -self.pan.x
        } else {
            self.pan.y = -self.pan.y
        }
        // Store flips in source coordinates, but let the user choose a screen axis.
        if horizontal == (self.turns % 2 == 0) {
            self.flip_x = !self.flip_x;
        } else {
            self.flip_y = !self.flip_y;
        }
    }

    pub fn fit(&mut self) {
        self.zoom = Zoom::Fit(1.0);
        self.pan = Vec2::ZERO;
    }

    pub fn original(&mut self) {
        self.zoom = Zoom::Pixels(1.0);
        self.pan = Vec2::ZERO;
    }

    fn source_uv(&self, uv: Vec2) -> Pos2 {
        let (u, v) = match self.turns {
            1 => (uv.y, 1.0 - uv.x),
            2 => (1.0 - uv.x, 1.0 - uv.y),
            3 => (1.0 - uv.y, uv.x),
            _ => (uv.x, uv.y),
        };
        pos2(
            if self.flip_x { 1.0 - u } else { u },
            if self.flip_y { 1.0 - v } else { v },
        )
    }

    fn image_mesh(&self, texture: TextureId, full: Rect, visible: Rect) -> Mesh {
        let mut mesh = Mesh::with_texture(texture);
        mesh.add_rect_with_uv(visible, Rect::ZERO, Color32::WHITE);
        for vertex in &mut mesh.vertices {
            vertex.uv = self.source_uv((vertex.pos - full.min) / full.size());
        }
        mesh
    }

    pub fn aligned(&self, canvas: Rect, size: Vec2, ppp: f32) -> Rect {
        let full = self.rect(canvas, size, ppp);
        if full.is_positive() && self.scale(canvas, size, ppp) == 1.0 {
            let min = (full.min.to_vec2() * ppp).round() / ppp;
            return Rect::from_min_size(min.to_pos2(), full.size());
        }
        full
    }

    pub fn uv_at(&self, full: Rect, pos: Pos2) -> Pos2 {
        self.source_uv((pos - full.min) / full.size())
    }

    pub fn screen_at(&self, full: Rect, uv: Vec2) -> Pos2 {
        let u = if self.flip_x { 1. - uv.x } else { uv.x };
        let v = if self.flip_y { 1. - uv.y } else { uv.y };
        full.min
            + full.size()
                * match self.turns {
                    1 => vec2(1. - v, u),
                    2 => vec2(1. - u, 1. - v),
                    3 => vec2(v, 1. - u),
                    _ => vec2(u, v),
                }
    }

    pub fn paint(
        &self,
        painter: &Painter,
        canvas: Rect,
        full: Rect,
        image: &TextureHandle,
        checker: Option<TextureId>,
    ) {
        if !full.is_positive() {
            return;
        }
        let visible = full.intersect(canvas).intersect(painter.clip_rect());
        if !visible.is_positive() {
            return;
        }
        let clipped = painter.with_clip_rect(canvas);
        if let Some(id) = checker {
            let uv = |point: Pos2| ((point - canvas.min) / (2.0 * CHECKER_CELL)).to_pos2();
            clipped.image(
                id,
                visible,
                Rect::from_min_max(uv(visible.min), uv(visible.max)),
                Color32::WHITE,
            );
        }
        clipped.add(self.image_mesh(image.id(), full, visible));
    }
}

pub fn checker_texture(ctx: &egui::Context) -> TextureHandle {
    let colors = crate::ui::palette();
    ctx.load_texture(
        "transparency-grid",
        ColorImage::new(
            [2, 2],
            vec![
                colors.checker_a,
                colors.checker_b,
                colors.checker_b,
                colors.checker_a,
            ],
        ),
        TextureOptions::NEAREST_REPEAT,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas() -> Rect {
        Rect::from_min_size(pos2(30.0, 20.0), vec2(800.0, 600.0))
    }

    fn near(a: Vec2, b: Vec2) {
        assert!((a - b).length() < 0.001, "{a:?} differs from {b:?}");
    }

    #[test]
    fn fit_and_original_use_physical_pixels() {
        let mut view = View::default();
        let size = vec2(3200.0, 1200.0);
        assert_eq!(view.scale(canvas(), size, 2.0), 0.5);
        near(view.rect(canvas(), size, 2.0).size(), vec2(800.0, 300.0));
        near(
            view.rect(canvas(), vec2(40.0, 10.0), 2.0).size(),
            vec2(20.0, 5.0),
        );
        view.original();
        assert_eq!(view.scale(canvas(), size, 2.0), 1.0);
        near(view.rect(canvas(), size, 2.0).size(), size / 2.0);
        view.rotate(true);
        view.fit();
        near(view.rect(canvas(), size, 2.0).size(), vec2(225.0, 600.0));
    }

    #[test]
    fn pointer_stays_on_same_texel_and_copied_view_aligns_other_resolutions() {
        let mut view = View::default();
        let size = vec2(1600.0, 1200.0);
        let pos = pos2(300.0, 370.0);
        view.pan_by(vec2(23.0, -12.0), canvas(), size, 1.0);
        let before = view.rect(canvas(), size, 1.0);
        view.zoom_at(2.5, pos, canvas(), size, 1.0);
        let after = view.rect(canvas(), size, 1.0);
        near(
            (pos - before.min) / before.size(),
            (pos - after.min) / after.size(),
        );
        let other = view;
        let larger = other.rect(canvas(), size * 2.0, 1.0);
        near(larger.center() - after.center(), Vec2::ZERO);
        near(larger.size(), after.size());
    }

    #[test]
    fn screen_flips_after_rotation_use_the_displayed_axes() {
        let mut view = View::default();
        let tl = Vec2::ZERO;
        view.rotate(true);
        assert_eq!(view.source_uv(tl), pos2(0.0, 1.0));
        view.flip(true);
        assert_eq!(view.source_uv(tl), pos2(0.0, 0.0));
        view.flip(false);
        assert_eq!(view.source_uv(tl), pos2(1.0, 0.0));
        view.flip(true);
        view.flip(false);
        view.rotate(false);
        assert_eq!(view, View::default());
    }

    #[test]
    fn extreme_zoom_uses_one_clipped_quad() {
        let mut view = View::default();
        let size = Vec2::splat(8192.0);
        view.original();
        view.zoom_at(100.0, canvas().center(), canvas(), size, 1.0);
        assert_eq!(view.scale(canvas(), size, 1.0), MAX_SCALE);
        let full = view.rect(canvas(), size, 1.0);
        let mesh = view.image_mesh(TextureId::Managed(1), full, full.intersect(canvas()));
        assert_eq!(mesh.vertices.len(), 4);
        assert_eq!(mesh.indices.len(), 6);
        for vertex in &mesh.vertices {
            assert!(canvas().contains(vertex.pos));
            near(vertex.uv.to_vec2(), (vertex.pos - full.min) / full.size());
        }
        view.pan_by(Vec2::splat(1e6), canvas(), size, 1.0);
        assert!(view
            .rect(canvas(), size, 1.0)
            .intersect(canvas())
            .is_positive());
    }
}
