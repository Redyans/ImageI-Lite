use super::*;

#[derive(Clone, Copy, Debug)]
struct Cell {
    frame: Rect,
    canvas: Rect,
}

fn workspace_regions(full: Rect) -> (Rect, Rect, Rect) {
    let status_height = 28.0;
    let strip_height = 88.0;
    let status_top = full.bottom() - status_height;
    let strip_top = (status_top - strip_height).max(full.top());
    (
        Rect::from_min_max(full.min, pos2(full.right(), status_top)),
        Rect::from_min_max(pos2(full.left(), strip_top), pos2(full.right(), status_top)),
        Rect::from_min_max(pos2(full.left(), status_top), full.max),
    )
}

fn thumbnail_indices(current: usize, total: usize, visible: usize) -> Vec<usize> {
    if total == 0 || visible == 0 {
        return Vec::new();
    }
    let count = visible.min(total);
    if count == total {
        return (0..total).collect();
    }
    let start = (current as isize - count as isize / 2).rem_euclid(total as isize) as usize;
    (0..count).map(|offset| (start + offset) % total).collect()
}

// Visible cards are scheduled from the center out, then one extra on
// each side. Keep this bounded even when the folder has thousands of files.
fn thumbnail_requests(visible: &[usize], total: usize) -> Vec<usize> {
    let mut order = Vec::with_capacity(visible.len() + 2);
    let Some((&first, &last)) = visible.first().zip(visible.last()) else {
        return order;
    };
    let mid = visible.len() / 2;
    for offset in 0..visible.len() {
        let i = if offset % 2 == 0 {
            mid + offset / 2
        } else {
            mid - offset.div_ceil(2)
        };
        order.push(visible[i]);
    }
    for i in [(first + total - 1) % total, (last + 1) % total] {
        if !order.contains(&i) {
            order.push(i);
        }
    }
    order
}

fn grid(area: Rect, count: usize, layout: LayoutMode) -> Vec<Cell> {
    if count == 1 {
        return vec![Cell {
            frame: area,
            canvas: area,
        }];
    }
    let cols = match layout {
        LayoutMode::Auto => {
            if count <= 4 {
                2
            } else {
                3
            }
        }
        LayoutMode::Row => count,
        LayoutMode::Columns(n) => n.clamp(1, count),
    };
    let rows = count.div_ceil(cols);
    let gap = 4.;
    let area = area.shrink(gap);
    let stride = (area.size() + Vec2::splat(gap)) / vec2(cols as f32, rows as f32);
    (0..count)
        .map(|i| {
            let frame = Rect::from_min_size(
                area.min + vec2((i % cols) as f32, (i / cols) as f32) * stride,
                stride - Vec2::splat(gap),
            );
            let mut canvas = frame.shrink(2.);
            if frame.height() >= 68. {
                canvas.min.y = frame.top() + 25.;
            }
            Cell { frame, canvas }
        })
        .collect()
}

fn cell_at(cells: &[Cell], p: Pos2) -> Option<usize> {
    cells.iter().position(|c| c.frame.contains(p))
}

fn drop_position(ctx: &Context) -> Option<Pos2> {
    // OLE can take over the mouse during an Explorer drag. In that case
    // egui's last hover is stale or missing. Read the client origin at drop.
    let (origin, hover) = ctx.input(|i| {
        (
            i.viewport().inner_rect.map(|r| r.min),
            i.pointer.hover_pos(),
        )
    });
    if let Some(origin) = origin {
        let mut point = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        // SAFETY: point is writable and lives until GetCursorPos returns.
        if unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point) } != 0 {
            return Some(
                (vec2(point.x as f32, point.y as f32) / ctx.pixels_per_point() - origin.to_vec2())
                    .to_pos2(),
            );
        }
    }
    hover
}

fn label(p: &Painter, r: Rect, text: &str, color: Color, size: f32) {
    if r.is_positive() {
        let text = p.layout(
            text.into(),
            FontId::proportional(size),
            color,
            f32::INFINITY,
        );
        p.with_clip_rect(r)
            .galley(r.left_center() - vec2(0., text.size().y / 2.), text, color);
    }
}

impl ImageApp {
    fn screen_view(&self, i: usize) -> View {
        if self.compare_ui.mode == Mode::Grid {
            self.slots[i].view
        } else {
            self.compare_ui.view
        }
    }
    fn image_hit(&self, cells: &[Cell], p: Pos2, ppp: f32) -> Option<usize> {
        let i = if self.compare_ui.mode == Mode::Grid {
            cell_at(cells, p)?
        } else {
            self.compare_ui.pair[0]
        };
        let s = &self.slots[i];
        let canvas = cells[i].canvas;
        s.image.as_ref()?;
        let rect = self.screen_view(i).aligned(canvas, s.size(), ppp);
        rect.intersect(canvas).contains(p).then_some(i)
    }

    fn pointer(&mut self, ui: &mut Ui, area: Rect, cells: &[Cell]) {
        let response = ui.interact(area, ui.id().with("canvas"), Sense::click_and_drag());
        let ctx = ui.ctx();
        let ppp = ctx.pixels_per_point();
        let (pos, pressed, scroll, focused) = ctx.input(|i| {
            let button = [PointerButton::Primary, PointerButton::Middle]
                .into_iter()
                .find(|&b| i.pointer.button_pressed(b));
            (
                i.pointer.interact_pos(),
                button.and_then(|b| {
                    i.pointer
                        .press_origin()
                        .or_else(|| i.pointer.interact_pos())
                        .map(|p| (b, p))
                }),
                i.raw_scroll_delta.y,
                i.focused,
            )
        });
        if !focused || egui::Popup::is_any_open(ctx) {
            self.drag = None;
            self.compare_ui.sliding = false;
            return;
        }
        let overlay = self.compare_ui.mode != Mode::Grid;
        let primary = self.compare_ui.pair[0];
        let active = |p| {
            if overlay {
                Some(primary)
            } else {
                cell_at(cells, p)
            }
        };
        if self.compare_ui.mode == Mode::Wipe {
            let divider = area.left() + self.compare_ui.split * area.width();
            if let Some((PointerButton::Primary, pt)) = pressed {
                self.compare_ui.sliding = area.contains(pt)
                    && (pt.x - divider).abs() < 9.
                    && ctx.layer_id_at(pt) == Some(ui.layer_id());
            }
            if self.compare_ui.sliding {
                self.drag = None;
                if let Some(pt) = pos {
                    self.compare_ui.split = ((pt.x - area.left()) / area.width()).clamp(0.01, 0.99);
                }
                self.compare_ui.sliding = ctx.input(|i| i.pointer.primary_down());
                ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                return;
            }
            if pos.is_some_and(|pt| area.contains(pt) && (pt.x - divider).abs() < 9.)
                && self.drag.is_none()
            {
                ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                return;
            }
        }
        if let Some((button, p)) = pressed {
            if area.contains(p) && ctx.layer_id_at(p) == Some(ui.layer_id()) {
                if let Some(index) = active(p) {
                    self.selected = index;
                }
                self.drag = Some(Drag {
                    index: self.image_hit(cells, p, ppp),
                    button,
                    last: p,
                });
            }
        }
        if let Some(mut drag) = self.drag.take() {
            if let Some(p) = pos {
                let down = ctx.input(|i| i.pointer.button_down(drag.button));
                let delta = p - drag.last;
                if let Some(i) = drag.index {
                    if self.slots[i].image.is_some() {
                        let size = self.slots[i].size();
                        if delta != Vec2::ZERO {
                            self.selected = i;
                            self.apply_view(|v| v.pan_by(delta, cells[i].canvas, size, ppp));
                        }
                        drag.last = p;
                        if down {
                            self.drag = Some(drag);
                        }
                    }
                } else if down && drag.button == PointerButton::Primary {
                    if delta.length_sq() >= 9. {
                        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                    } else {
                        self.drag = Some(drag);
                    }
                }
            }
        }
        if let Some(pos) = pos.filter(|p| area.contains(*p) && response.contains_pointer()) {
            if self.image_hit(cells, pos, ppp).is_some() {
                ctx.set_cursor_icon(if self.drag.is_some() {
                    egui::CursorIcon::Grabbing
                } else if self.picker {
                    egui::CursorIcon::Crosshair
                } else {
                    egui::CursorIcon::Grab
                });
            }
            if scroll != 0. && self.drag.is_none() {
                if let Some(index) = active(pos) {
                    let canvas = cells[index].canvas;
                    if let Some(_tex) = self.slots[index]
                        .image
                        .as_ref()
                        .filter(|_| canvas.contains(pos))
                    {
                        let size = self.slots[index].size();
                        self.selected = index;
                        let anchor = if self.image_hit(cells, pos, ppp).is_some() {
                            pos
                        } else {
                            canvas.center()
                        };
                        let factor = (scroll * 0.004).clamp(-4., 4.).exp();
                        self.apply_view(|v| v.zoom_at(factor, anchor, canvas, size, ppp));
                    }
                }
            }
        }
    }

    fn thumbnail_hovered(&self, ui: &Ui, region: Rect) -> bool {
        if !self.thumbnail_strip_enabled()
            || self.drag.is_some()
            || egui::Popup::is_any_open(ui.ctx())
        {
            return false;
        }
        let pointer = ui.input(|input| {
            let pointer = &input.pointer;
            if !input.focused
                || (pointer.any_down()
                    && !pointer.press_origin().is_some_and(|p| region.contains(p)))
            {
                return None;
            }
            pointer.hover_pos()
        });
        pointer
            .is_some_and(|p| region.contains(p) && ui.ctx().layer_id_at(p) == Some(ui.layer_id()))
    }

    pub(super) fn workspace(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        let (base, strip, mut status) = workspace_regions(full);
        let mut area = base;
        let mut cells = grid(area, self.slots.len(), self.layout);
        if self.compare_ui.mode != Mode::Grid && !self.pair_valid() {
            self.set_mode(Mode::Grid);
        }
        let mut overlay_height = 0.0;
        if self.compare_ui.mode != Mode::Grid {
            let head = Rect::from_min_size(area.min, vec2(area.width(), 32.));
            if self.overlay_bar(ui, head) {
                area.min.y += 32.;
                overlay_height = 32.0;
                cells = vec![
                    Cell {
                        frame: area,
                        canvas: area
                    };
                    self.slots.len()
                ];
            }
        }
        let (paths, hovering) = ctx.input(|i| {
            let paths = i
                .raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect::<Vec<_>>();
            (paths, !i.raw.hovered_files.is_empty())
        });
        let target = if hovering || !paths.is_empty() {
            drop_position(&ctx).and_then(|p| self.side_at(&ctx, &cells, p))
        } else {
            None
        };
        if !paths.is_empty() {
            self.drop_paths(paths, target);
            area = base;
            if self.compare_ui.mode != Mode::Grid {
                area.min.y += overlay_height;
            }
            if self.compare_ui.mode == Mode::Grid {
                cells = grid(area, self.slots.len(), self.layout);
            } else {
                cells = vec![
                    Cell {
                        frame: area,
                        canvas: area
                    };
                    self.slots.len()
                ];
            }
        }
        // Painting, fit and pan always use the full canvas. Clip only input
        // so the overlay cannot zoom, drag or sample the image underneath.
        let show_strip = !hovering && self.thumbnail_hovered(ui, strip.union(status));
        let mut input_area = area;
        if show_strip {
            input_area.max.y = strip.top() - 0.01;
        }
        self.pointer(ui, input_area, &cells);
        let toggle = if !self.comparing() && self.files.len() > 1 {
            let rect =
                Rect::from_center_size(status.right_center() - vec2(20., 0.), vec2(32., 24.));
            status.max.x = rect.left() - 3.;
            Some(rect)
        } else {
            None
        };
        {
            let p = ui.painter();
            if self.compare_ui.mode == Mode::Grid {
                for (i, &cell) in cells.iter().enumerate() {
                    self.paint_cell(p, i, cell, hovering && target == Some(i));
                }
            } else {
                self.ensure_diff();
                self.paint_overlay(&ctx, p, area);
            }
            self.status(p, status, cells[self.selected].canvas);
        }
        if show_strip {
            self.thumbnail_strip(ui, strip);
        } else {
            self.hide_thumbnails();
        }
        if self.picker {
            let p = ui.painter();
            self.pick(&ctx, p, status, &cells, input_area);
        }
        self.tiles.finish(&self.loader, &mut self.next_id);
        caption_drag(ui, status, "status");
        if let Some(rect) = toggle {
            let enabled = self.thumbnail_strip_enabled();
            let hint = if enabled {
                "关闭底部悬停预览"
            } else {
                "开启底部悬停预览"
            };
            let response = ui
                .interact(rect, ui.id().with("toggle-thumbnails"), Sense::click())
                .on_hover_text(hint);
            response
                .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, hint));
            let p = ui.painter();
            p.rect_filled(
                Rect::from_min_max(status.right_top(), full.max),
                0,
                palette().top,
            );
            let fill = if response.is_pointer_button_down_on() {
                palette().selected
            } else if response.hovered() || response.has_focus() {
                palette().hover
            } else {
                palette().bar
            };
            p.rect_filled(rect, 4, fill);
            let c = rect.center();
            let dy = if show_strip { 2.5 } else { -2.5 };
            p.add(egui::Shape::line(
                vec![c + vec2(-5., -dy), c + vec2(0., dy), c + vec2(5., -dy)],
                Stroke::new(
                    1.6_f32,
                    if response.hovered() || response.has_focus() {
                        palette().blue
                    } else {
                        palette().ink
                    },
                ),
            ));
            if response.clicked() {
                self.set_thumbnail_strip(!enabled);
                ui.ctx().request_repaint();
            }
        }
    }

    fn thumbnail_strip(&mut self, ui: &mut Ui, bar: Rect) {
        let total = self.files.len();
        if total < 2 || !bar.is_positive() {
            self.sync_thumbnail_requests(&[]);
            return;
        }
        let slot_width = 104.0;
        let gap = 7.0;
        let fit = ((bar.width() - 24.0) / (slot_width + gap)).floor().max(3.0) as usize;
        let mut count = fit.min(11).min(total);
        if count < total && count % 2 == 0 {
            count -= 1;
        }
        let selected = self.current.unwrap_or(0).min(total - 1);
        if count == total {
            self.thumbnail_center = None;
        } else if self.drag.is_none()
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.rect_contains_pointer(bar)
        {
            let delta = ui.input(|i| i.raw_scroll_delta);
            let wheel = if delta.x.abs() > delta.y.abs() {
                delta.x
            } else {
                delta.y
            };
            if wheel != 0. {
                let step = if wheel > 0. { -1 } else { 1 };
                let center = self.thumbnail_center.unwrap_or(selected);
                self.thumbnail_center =
                    Some((center as isize + step).rem_euclid(total as isize) as usize);
            }
        }
        let indices = thumbnail_indices(self.thumbnail_center.unwrap_or(selected), total, count);
        self.sync_thumbnail_requests(&thumbnail_requests(&indices, total));

        let painter = ui.painter().with_clip_rect(bar);
        painter.rect_filled(bar, 0, palette().bar);
        painter.hline(
            bar.x_range(),
            bar.top(),
            Stroke::new(1.0_f32, palette().line),
        );
        let item_height = (bar.height() - 10.0).max(1.0);
        let all_width = count as f32 * slot_width + count.saturating_sub(1) as f32 * gap;
        let first_x = bar.center().x - all_width * 0.5;
        let first_y = bar.center().y - item_height * 0.5;
        let mut chosen = None;
        for (position, &index) in indices.iter().enumerate() {
            let texture = self.thumbnail_texture(index);
            let path = &self.files[index];
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let rect = Rect::from_min_size(
                pos2(first_x + position as f32 * (slot_width + gap), first_y),
                vec2(slot_width, item_height),
            );
            let response = ui
                .interact(
                    rect,
                    ui.id().with(("thumbnail", index, path)),
                    Sense::click(),
                )
                .on_hover_text(format!("{} / {}  ·  {}", index + 1, total, name));
            let active = index == selected;
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::WidgetType::Button, true, active, name.as_ref())
            });
            let fill = if response.is_pointer_button_down_on() || active {
                palette().selected
            } else if response.hovered() {
                palette().hover
            } else {
                palette().top
            };
            painter.rect_filled(rect, 5, fill);
            let stroke = if active || response.has_focus() {
                Stroke::new(1.5_f32, palette().blue)
            } else {
                Stroke::new(1.0_f32, palette().line)
            };
            painter.rect_stroke(rect, 5, stroke, StrokeKind::Inside);

            let image_area = Rect::from_min_max(
                rect.min + vec2(6.0, 5.0),
                pos2(rect.right() - 6.0, rect.top() + item_height - 22.0),
            );
            if let Some(texture) = texture {
                let size = texture.size_vec2();
                let scale = (image_area.width() / size.x).min(image_area.height() / size.y);
                if scale.is_finite() && scale > 0.0 {
                    let image_rect = Rect::from_center_size(image_area.center(), size * scale);
                    painter.image(
                        texture.id(),
                        image_rect,
                        Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                        Color::WHITE,
                    );
                }
            } else {
                painter.rect_filled(image_area, 3, palette().bg);
                let state = if self.thumbnail_failures.contains(path) {
                    "无预览"
                } else {
                    "加载中"
                };
                painter.text(
                    image_area.center(),
                    Align2::CENTER_CENTER,
                    state,
                    FontId::proportional(11.0),
                    palette().muted,
                );
            }
            let caption = Rect::from_center_size(
                pos2(rect.center().x, rect.bottom() - 11.0),
                vec2(rect.width() - 10., 19.),
            );
            let color = if active {
                palette().ink
            } else {
                palette().muted
            };
            let mut job = egui::text::LayoutJob::simple_singleline(
                name.into_owned(),
                FontId::proportional(12.),
                color,
            );
            job.wrap.max_width = caption.width();
            job.wrap.max_rows = 1;
            job.wrap.break_anywhere = true;
            let galley = painter.layout_job(job);
            painter.with_clip_rect(caption).galley(
                caption.center() - galley.size() * 0.5,
                galley,
                color,
            );
            if response.clicked() {
                chosen = Some(index);
            }
        }
        if let Some(index) = chosen {
            self.select_file(index);
            ui.ctx().request_repaint();
        }
    }

    fn side_at(&self, ctx: &Context, cells: &[Cell], pos: Pos2) -> Option<usize> {
        if self.compare_ui.mode == Mode::Grid {
            return cell_at(cells, pos);
        }
        let c = &self.compare_ui;
        let canvas = cells.first()?.canvas;
        let b = match c.mode {
            Mode::Wipe => pos.x > canvas.left() + canvas.width() * c.split,
            Mode::Blink => c.show_b ^ ctx.input(|i| i.key_down(Key::Space)),
            _ => false,
        };
        canvas.contains(pos).then_some(c.pair[usize::from(b)])
    }

    fn overlay_bar(&mut self, ui: &mut Ui, head: Rect) -> bool {
        ui.painter().rect_filled(head, 0, palette().top);
        let [a, b] = self.compare_ui.pair;
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(head.shrink2(vec2(8., 0.)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                if ui.button("返回并排").clicked() {
                    self.set_mode(Mode::Grid);
                    return;
                }
                for (mode, text) in [
                    (Mode::Blink, "A/B"),
                    (Mode::Wipe, "分割线"),
                    (Mode::Difference, "差异"),
                ] {
                    if ui
                        .selectable_label(self.compare_ui.mode == mode, text)
                        .clicked()
                    {
                        self.set_mode(mode);
                    }
                }
                ui.separator();
                let c = &mut self.compare_ui;
                match c.mode {
                    Mode::Blink => {
                        let b = c.show_b ^ ui.input(|i| i.key_down(Key::Space));
                        if ui.selectable_label(!b, "A").clicked() {
                            c.show_b = false;
                        }
                        if ui.selectable_label(b, "B").clicked() {
                            c.show_b = true;
                        }
                        if head.width() > 930. {
                            ui.label(RichText::new("按住空格切换").color(palette().muted));
                        }
                    }
                    Mode::Wipe => {
                        if ui.button("分割线居中").clicked() {
                            c.split = 0.5;
                        }
                    }
                    Mode::Difference => {
                        let mut gain = c.gain;
                        if ui
                            .add(egui::Slider::new(&mut gain, 1..=16).text("增益"))
                            .changed()
                        {
                            c.gain = gain;
                            self.clear_difference();
                        }
                    }
                    _ => {}
                }
                let mut r = head;
                r.min.x = ui.next_widget_position().x + 8.;
                let note = if self.slots[a].dimensions != self.slots[b].dimensions {
                    "按 A 画幅对齐   "
                } else {
                    ""
                };
                label(
                    ui.painter(),
                    r,
                    &format!(
                        "{note}A   {}      B   {}",
                        self.slots[a].name(),
                        self.slots[b].name()
                    ),
                    palette().muted,
                    12.,
                );
            },
        );
        self.compare_ui.mode != Mode::Grid
    }

    fn paint_overlay(&mut self, ctx: &Context, p: &Painter, canvas: Rect) {
        let c = &self.compare_ui;
        let [a, b] = c.pair;
        let full = c
            .view
            .aligned(canvas, self.slots[a].size(), p.pixels_per_point());
        let mut draw = |slot: &Slot, clip: Rect| {
            let p = p.with_clip_rect(clip);
            if slot.image.is_some() && full.is_positive() {
                self.tiles
                    .paint(&p, slot, canvas, c.view, full, self.checker.id());
            } else {
                let msg = slot
                    .error
                    .as_deref()
                    .or_else(|| self.slots[a].error.as_deref())
                    .or_else(|| self.slots[b].error.as_deref())
                    .unwrap_or("正在准备对比…");
                p.text(
                    clip.center(),
                    Align2::CENTER_CENTER,
                    msg,
                    FontId::proportional(14.),
                    palette().muted,
                );
            }
        };
        match c.mode {
            Mode::Blink => {
                let show = c.show_b ^ ctx.input(|i| i.key_down(Key::Space));
                draw(&self.slots[if show { b } else { a }], canvas);
            }
            Mode::Wipe => {
                let x = canvas.left() + canvas.width() * c.split;
                draw(
                    &self.slots[a],
                    Rect::from_min_max(canvas.min, pos2(x, canvas.bottom())),
                );
                draw(
                    &self.slots[b],
                    Rect::from_min_max(pos2(x, canvas.top()), canvas.max),
                );
                p.vline(x, canvas.y_range(), Stroke::new(2.0_f32, palette().split));
                let center = pos2(x, canvas.center().y);
                p.rect_filled(
                    Rect::from_center_size(center, vec2(23., 36.)),
                    8,
                    palette().blue,
                );
                p.text(
                    center,
                    Align2::CENTER_CENTER,
                    "‹ ›",
                    FontId::proportional(16.),
                    palette().bg,
                );
            }
            Mode::Difference => draw(&c.diff, canvas),
            _ => {}
        }
    }

    fn pick(&mut self, ctx: &Context, p: &Painter, bar: Rect, cells: &[Cell], input_area: Rect) {
        let mut message = "取色   ·   悬停查看原图像素，单击复制 HEX".to_owned();
        let mut color = None;
        let mut hover = None;
        if !egui::Popup::is_any_open(ctx) && !self.compare_ui.sliding {
            if let Some(pos) = ctx
                .pointer_hover_pos()
                .filter(|pos| input_area.contains(*pos))
            {
                if let Some(i) = self.side_at(ctx, cells, pos) {
                    let canvas = cells[i].canvas;
                    let view = self.screen_view(i);
                    let size = self.slots[i].size();
                    let reference = if self.compare_ui.mode == Mode::Grid {
                        size
                    } else {
                        self.slots[self.compare_ui.pair[0]].size()
                    };
                    let full = view.aligned(canvas, reference, p.pixels_per_point());
                    if let Some((x, y)) =
                        tiles::pixel(view, full, pos, size).filter(|_| canvas.contains(pos))
                    {
                        let slot = &self.slots[i];
                        let point = (slot.revision, x, y);
                        hover = Some(point);
                        if ctx.input(|i| i.pointer.primary_clicked())
                            && !self.compare_ui.sliding
                            && slot.image.is_some()
                            && slot.request.is_none()
                            && !(self.compare_ui.mode == Mode::Wipe
                                && (pos.x - canvas.left() - self.compare_ui.split * canvas.width())
                                    .abs()
                                    < 9.)
                        {
                            self.pending_sample = Some(point);
                        }
                        let prefix = if self.compare_ui.mode == Mode::Difference {
                            "原图 A".to_owned()
                        } else {
                            format!("画布 {}", i + 1)
                        };
                        if let Some([r, g, b, a]) = self.tiles.sample(slot, x, y) {
                            message=format!("{prefix}    X {x}   Y {y}      RGBA   {r}, {g}, {b}, {a}      #{r:02X}{g:02X}{b:02X}{a:02X}");
                            color = Some(Color::from_rgb(r, g, b));
                        } else {
                            message =
                                self.tiles
                                    .error(slot)
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| {
                                        format!("{prefix}    X {x}   Y {y}      正在读取原图像素…")
                                    });
                        }
                    }
                }
            }
        }
        if let Some((rev, x, y)) = self.pending_sample {
            if let Some(s) = self.slots.iter().find(|s| s.revision == rev) {
                if let Some([r, g, b, a]) = self.tiles.sample(s, x, y) {
                    let hex = format!("#{r:02X}{g:02X}{b:02X}{a:02X}");
                    ctx.copy_text(hex.clone());
                    self.copied = Some((hex, Instant::now()));
                    self.pending_sample = None;
                } else if self.tiles.error(s).is_some() {
                    self.pending_sample = None;
                }
            } else {
                self.pending_sample = None;
            }
        }
        if let Some((hex, time)) = &self.copied {
            if time.elapsed() < Duration::from_secs(1) {
                if hover.is_none() || bar.width() < 770. {
                    message = format!("已复制  {hex}");
                } else {
                    message.push_str("     已复制");
                }
                ctx.request_repaint_after(Duration::from_secs(1));
            }
        }
        p.rect_filled(bar, 0, palette().top);
        p.rect_filled(
            Rect::from_center_size(bar.left_center() + vec2(18., 0.), Vec2::splat(16.)),
            3,
            color.unwrap_or(palette().line),
        );
        label(
            p,
            Rect::from_min_max(bar.min + vec2(37., 0.), bar.max),
            &message,
            palette().ink,
            12.,
        );
    }

    fn paint_cell(&mut self, p: &Painter, i: usize, cell: Cell, drop_target: bool) {
        let s = &self.slots[i];
        let multi = self.comparing();
        let selected = i == self.selected;
        let Cell { frame, canvas } = cell;
        let p = p.with_clip_rect(frame);
        if multi {
            p.rect_filled(frame, 4, palette().top);
            p.rect_filled(canvas, 0, palette().bg);
            if canvas.top() - frame.top() > 10. {
                let h = Rect::from_min_max(frame.min, pos2(frame.right(), canvas.top()));
                let num = h.left_center() + vec2(16., 0.);
                p.rect_filled(
                    Rect::from_center_size(num, vec2(20., 16.)),
                    4,
                    if selected {
                        palette().selected
                    } else {
                        palette().line
                    },
                );
                p.text(
                    num,
                    Align2::CENTER_CENTER,
                    (i + 1).to_string(),
                    FontId::proportional(11.),
                    if selected {
                        palette().blue
                    } else {
                        palette().ink
                    },
                );
                let mut name = h;
                name.min.x += 33.;
                name.max.x -= 6.;
                let title = if s.path.is_some() {
                    s.name()
                } else {
                    "空画布".into()
                };
                label(
                    &p,
                    name,
                    &title,
                    if selected {
                        palette().ink
                    } else {
                        palette().muted
                    },
                    12.,
                );
            }
        }
        let c = p.with_clip_rect(canvas);
        let center = canvas.center();
        if s.image.is_some() {
            let full = s.view.aligned(canvas, s.size(), p.pixels_per_point());
            self.tiles
                .paint(&c, s, canvas, s.view, full, self.checker.id());
        } else if s.error.is_some() {
            c.text(
                center,
                Align2::CENTER_CENTER,
                "读取失败",
                FontId::proportional(14.),
                palette().error,
            );
        } else if s.request.is_some() || (!multi && self.scan.is_some()) {
            if let Some((tex, view, size, transparent)) = &self.previous {
                let full = view.aligned(canvas, *size, p.pixels_per_point());
                view.paint(
                    &c,
                    canvas,
                    full,
                    tex,
                    transparent.then(|| self.checker.id()),
                );
                return;
            }
            c.text(
                center,
                Align2::CENTER_CENTER,
                "正在加载…",
                FontId::proportional(13.),
                palette().muted,
            );
        } else if multi {
            c.text(
                center,
                Align2::CENTER_CENTER,
                if canvas.width() > 110. {
                    "＋   拖入图片"
                } else {
                    "＋"
                },
                FontId::proportional(14.),
                palette().muted,
            );
        } else {
            let a = center - vec2(0., 44.);
            let box_rect = Rect::from_center_size(a, vec2(55., 43.));
            c.rect_stroke(
                box_rect,
                8,
                Stroke::new(2.0_f32, palette().blue),
                StrokeKind::Inside,
            );
            c.circle_filled(a + vec2(11., -8.), 4., palette().blue);
            c.line(
                vec![
                    a + vec2(-20., 10.),
                    a + vec2(-8., -4.),
                    a + vec2(3., 7.),
                    a + vec2(9., 2.),
                    a + vec2(20., 12.),
                ],
                Stroke::new(2.0_f32, palette().blue),
            );
            c.text(
                center + vec2(0., 9.),
                Align2::CENTER_CENTER,
                "拖入图片或文件夹",
                FontId::proportional(19.),
                palette().ink,
            );
            c.text(
                center + vec2(0., 43.),
                Align2::CENTER_CENTER,
                "Ctrl + O  打开图片      ·      拖入 2–9 张图片进行对比",
                FontId::proportional(13.),
                palette().muted,
            );
        }
        if multi || drop_target {
            let stroke = if drop_target {
                Stroke::new(2.0_f32, palette().drop)
            } else if selected {
                Stroke::new(1.5_f32, palette().blue)
            } else {
                Stroke::new(1.0_f32, palette().line)
            };
            p.rect_stroke(frame, 4, stroke, StrokeKind::Inside);
        }
    }

    fn status(&self, p: &Painter, bar: Rect, canvas: Rect) {
        p.rect_filled(bar, 0, palette().top);
        let s = self.active();
        let name = if let Some(e) = self.tiles.error(s) {
            e.to_owned()
        } else if let Some(e) = &s.error {
            e.clone()
        } else if s.request.is_some() && s.image.is_none() {
            format!("正在加载   ·   {}", s.name())
        } else if !self.notice.is_empty() {
            self.notice.clone()
        } else if self.compare_ui.mode == Mode::Difference {
            let diff = &self.compare_ui.diff;
            if let Some(err) = self.tiles.error(diff) {
                err.to_owned()
            } else if diff.source.is_some() {
                "差异高亮   ·   概览按缩略图比较，放大查看原图差异".into()
            } else {
                "差异高亮   ·   暗色表示相同，橙黄表示差异".into()
            }
        } else if self.comparing() {
            format!(
                "画布 {} / {}     ·     {}     ·     {}",
                self.selected + 1,
                self.slots.len(),
                if self.sync { "同步" } else { "独立" },
                s.name()
            )
        } else if let Some(index) = self.current {
            format!(
                "{} / {}     ·     {}",
                index + 1,
                self.files.len(),
                s.name()
            )
        } else {
            s.name()
        };
        let mut left = bar.shrink2(vec2(13., 0.));
        if s.image.is_some() {
            let (w, h) = s.dimensions;
            let scale =
                self.screen_view(self.selected)
                    .scale(canvas, s.size(), p.pixels_per_point());
            let stage = if s.request.is_some() {
                "预览   ·   "
            } else if s.source.is_some() {
                "分块   ·   "
            } else if self.playback.active() {
                if self.playback.paused() {
                    "空格继续   ·   "
                } else {
                    "空格暂停   ·   "
                }
            } else {
                ""
            };
            let info = format!(
                "{stage}{w} × {h}     ·     {}     ·     {:.0}%",
                s.channel.label(),
                scale * 100.
            );
            let bounds = p.text(
                left.right_center(),
                Align2::RIGHT_CENTER,
                info,
                FontId::proportional(12.),
                palette().muted,
            );
            left.max.x = bounds.left() - 16.;
        }
        label(
            p,
            left,
            &name,
            if s.error.is_some() {
                palette().error
            } else {
                palette().muted
            },
            12.,
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, RawInput, ViewportId};

    fn frame(ctx: &Context, app: &mut ImageApp, events: Vec<Event>) -> egui::FullOutput {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200., 800.))),
            events,
            focused: true,
            ..Default::default()
        };
        ctx.run(input, |ctx| app.render(ctx))
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::default(),
        }
    }

    fn test_app(count: usize) -> (Context, ImageApp) {
        let ctx = Context::default();
        let mut app = ImageApp::new(&ctx, vec![]);
        app.reset_slots(count);
        let tex = ctx.load_texture(
            "test",
            egui::ColorImage::filled([200, 100], Color::WHITE),
            TextureOptions::LINEAR,
        );
        for s in &mut app.slots {
            s.image = Some(tex.clone());
            s.transparent = true;
        }
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![]);
        (ctx, app)
    }

    fn drag(ctx: &Context, app: &mut ImageApp, start: Pos2, end: Pos2) -> bool {
        frame(ctx, app, vec![Event::PointerMoved(start)]);
        frame(ctx, app, vec![button(start, true)]);
        let output = frame(ctx, app, vec![Event::PointerMoved(end)]);
        frame(ctx, app, vec![button(end, false)]);
        output.viewport_output[&ViewportId::ROOT]
            .commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::StartDrag))
    }

    #[test]
    fn drag_target_is_locked_to_start_point() {
        for (n, image, blank) in [
            (1, pos2(600., 423.), pos2(390., 423.)),
            (4, pos2(900., 260.), pos2(785., 260.)),
        ] {
            let (ctx, mut app) = test_app(n);
            assert!(
                drag(&ctx, &mut app, blank, image),
                "no window drag with {n} canvases"
            );
            assert!(app.slots.iter().all(|s| s.view == View::default()));
            assert!(!drag(&ctx, &mut app, image, blank));
            assert_ne!(app.active().view, View::default());
            assert!(app.slots.iter().all(|s| s.view == app.active().view));
            if n == 4 {
                assert_eq!(app.selected, 1);
            }
            assert!(drag(&ctx, &mut app, pos2(600., 18.), pos2(610., 28.)));
            assert!(drag(&ctx, &mut app, pos2(1120., 55.), pos2(1160., 80.)));
        }
    }

    #[test]
    fn repeated_wheel_at_max_zoom_does_not_grow_paint_work() {
        let (ctx, mut app) = test_app(9);
        let pos = pos2(600., 435.);
        let initial = frame(&ctx, &mut app, vec![Event::PointerMoved(pos)]);
        let mut peak = 0;
        for _ in 0..60 {
            let output = frame(
                &ctx,
                &mut app,
                vec![Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., 60.),
                    modifiers: Modifiers::default(),
                }],
            );
            peak = peak.max(output.shapes.len());
        }
        assert_eq!(app.selected, 4);
        assert_eq!(
            app.active().view.scale(
                Rect::from_min_size(Pos2::ZERO, vec2(390., 200.)),
                vec2(200., 100.),
                1.
            ),
            64.
        );
        assert!(
            peak <= initial.shapes.len() + 2,
            "{} -> {peak}",
            initial.shapes.len()
        );
        assert!(app.slots.iter().all(|s| s.view == app.active().view));
    }

    #[test]
    fn menus_can_open_without_starting_a_window_drag() {
        let (ctx, mut app) = test_app(4);
        for x in [286., 332.] {
            let pos = pos2(x, 18.);
            frame(&ctx, &mut app, vec![Event::PointerMoved(pos)]);
            frame(&ctx, &mut app, vec![button(pos, true)]);
            frame(&ctx, &mut app, vec![button(pos, false)]);
            assert!(egui::Popup::is_any_open(&ctx), "menu at {x}");
            assert!(app.drag.is_none());
            egui::Popup::close_all(&ctx);
        }
    }

    #[test]
    fn divider_captures_pointer_and_ab_uses_the_same_focus() {
        let (ctx, mut app) = test_app(2);
        for (i, s) in app.slots.iter_mut().enumerate() {
            s.path = Some(format!("{i}.png").into());
        }
        app.set_mode(Mode::Wipe);
        frame(&ctx, &mut app, vec![]);
        assert!(!drag(&ctx, &mut app, pos2(600., 450.), pos2(920., 452.)));
        assert!((app.compare_ui.split - 920. / 1200.).abs() < 0.01);
        assert_eq!(app.compare_ui.view, View::default());
        assert!(!drag(&ctx, &mut app, pos2(555., 450.), pos2(565., 453.)));
        let v = app.compare_ui.view;
        assert_ne!(v, View::default());
        app.set_mode(Mode::Blink);
        let cells = vec![
            Cell {
                frame: Rect::EVERYTHING,
                canvas: Rect::EVERYTHING
            };
            2
        ];
        let pos = pos2(555., 450.);
        assert_eq!(app.side_at(&ctx, &cells, pos), Some(0));
        for down in [true, false] {
            frame(
                &ctx,
                &mut app,
                vec![Event::Key {
                    key: Key::Space,
                    physical_key: None,
                    pressed: down,
                    repeat: false,
                    modifiers: Default::default(),
                }],
            );
            assert_eq!(app.side_at(&ctx, &cells, pos), Some(usize::from(down)));
            assert_eq!(app.compare_ui.view, v);
        }
    }

    #[test]
    fn grid_sizes_and_non_overlapping_cells() {
        let area = Rect::from_min_size(Pos2::ZERO, vec2(640., 318.));
        for n in 2..=9 {
            for mode in [
                LayoutMode::Auto,
                LayoutMode::Row,
                LayoutMode::Columns(1),
                LayoutMode::Columns(4),
            ] {
                let cells = grid(area, n, mode);
                let columns = cells
                    .iter()
                    .take_while(|c| c.frame.top() == cells[0].frame.top())
                    .count();
                assert_eq!(
                    columns,
                    match mode {
                        LayoutMode::Auto =>
                            if n <= 4 {
                                2
                            } else {
                                3
                            },
                        LayoutMode::Row => n,
                        LayoutMode::Columns(k) => k.min(n),
                    }
                );
                for (i, c) in cells.iter().enumerate() {
                    assert!(
                        area.contains_rect(c.frame)
                            && c.frame.contains_rect(c.canvas)
                            && c.canvas.is_positive()
                    );
                    assert_eq!(cell_at(&cells, c.canvas.center()), Some(i));
                    assert!(cells[..i].iter().all(|a| !a.frame.intersects(c.frame)));
                }
            }
        }
    }

    #[test]
    fn thumbnail_window_centers_selection_wraps_and_does_not_duplicate_short_lists() {
        assert_eq!(thumbnail_indices(0, 10, 7), [7, 8, 9, 0, 1, 2, 3]);
        assert_eq!(thumbnail_indices(5, 10, 7), [2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(thumbnail_indices(3, 4, 9), [0, 1, 2, 3]);
        assert_eq!(thumbnail_indices(0, 0, 9), Vec::<usize>::new());
        assert_eq!(thumbnail_requests(&[9, 0, 1], 10), [0, 9, 1, 8, 2]);
        for total in 2..=300 {
            for count in 3..=11 {
                let indices = thumbnail_indices(0, total, count);
                let request = thumbnail_requests(&indices, total);
                assert_eq!(request.len(), (count + 2).min(total));
                assert_eq!(request.iter().collect::<HashSet<_>>().len(), request.len());
                assert!(indices.iter().all(|i| request[..indices.len()].contains(i)));
            }
        }
    }

    #[test]
    fn thumbnail_strip_overlays_the_canvas_and_preserves_the_status_bar() {
        let full = Rect::from_min_size(Pos2::ZERO, vec2(1200., 700.));
        let (canvas, strip, status) = workspace_regions(full);
        assert_eq!(canvas.height(), 672.);
        assert_eq!(strip.height(), 88.);
        assert_eq!(status.height(), 28.);
        assert!(canvas.contains_rect(strip));
        assert_eq!(strip.bottom(), status.top());
        assert_eq!(canvas.bottom(), status.top());
    }

    #[test]
    fn thumbnail_captions_are_clipped_at_minimum_size_and_scaled_dpi() {
        let (ctx, mut app) = test_app(1);
        app.files = (0..40)
            .map(|i| PathBuf::from(format!("长文件名 文件夹中的样图第 {i} 个版本.png")))
            .collect();
        app.current = Some(0);
        app.slots[0].path = Some(app.files[0].clone());
        for scale in [1.0, 1.25, 1.5] {
            for (size, expected) in [
                (vec2(640., 420.), 5),
                (vec2(1200., 800.), 9),
                (vec2(1920., 1080.), 11),
            ] {
                let mut input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    events: vec![Event::PointerMoved(pos2(size.x / 2., size.y - 14.))],
                    focused: true,
                    ..Default::default()
                };
                input
                    .viewports
                    .get_mut(&ViewportId::ROOT)
                    .unwrap()
                    .native_pixels_per_point = Some(scale);
                let output = ctx.run(input, |ctx| app.render(ctx));
                assert_eq!(output.pixels_per_point, scale);
                let captions = output.shapes.iter().filter(|s| {
                    matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().starts_with("长文件名"))
                        && s.clip_rect.top() >= size.y - 116. && s.clip_rect.bottom() <= size.y - 28.
                }).collect::<Vec<_>>();
                assert_eq!(captions.len(), expected);
                assert!(captions.iter().all(|s| s.clip_rect.width() <= 94.1));
                assert!(captions
                    .windows(2)
                    .all(|pair| pair[0].clip_rect.right() < pair[1].clip_rect.left()));
                assert_eq!(app.thumbnail_window.len(), expected + 2);
            }
        }
    }

    #[test]
    fn thumbnail_hover_follows_bottom_and_status_and_hides_on_leave() {
        let (ctx, mut app) = test_app(1);
        app.files = vec!["a.png".into(), "b.png".into()];
        app.current = Some(0);
        app.slots[0].path = Some(app.files[0].clone());
        let main = pos2(600., 375.);
        let bottom = pos2(600., 786.);
        let card = pos2(545., 730.);
        frame(&ctx, &mut app, vec![Event::PointerMoved(main)]);
        assert!(app.thumbnail_window.is_empty());
        for pos in [bottom, card, pos2(600., 772.), bottom] {
            frame(&ctx, &mut app, vec![Event::PointerMoved(pos)]);
            assert_eq!(app.thumbnail_window.len(), 2);
        }
        app.thumbnail_center = Some(1);
        frame(&ctx, &mut app, vec![Event::PointerMoved(main)]);
        assert!(app.thumbnail_window.is_empty() && app.thumbnail_requests.is_empty());
        assert!(app.thumbnail_center.is_none());
        assert!(app.thumbnail_strip_enabled());
        frame(&ctx, &mut app, vec![Event::PointerMoved(card)]);
        assert_eq!(app.thumbnail_window.len(), 2);
        frame(&ctx, &mut app, vec![Event::PointerGone]);
        assert!(app.thumbnail_window.is_empty() && app.thumbnail_requests.is_empty());
        app.settings.thumbnail_strip = false;
        frame(&ctx, &mut app, vec![Event::PointerMoved(bottom)]);
        assert!(app.thumbnail_window.is_empty());
        app.settings.thumbnail_strip = true;
        app.files.pop();
        frame(&ctx, &mut app, vec![Event::PointerMoved(card)]);
        assert!(app.thumbnail_window.is_empty());
        app.reset_slots(2);
        app.files = vec!["a.png".into(), "b.png".into()];
        frame(&ctx, &mut app, vec![Event::PointerMoved(bottom)]);
        assert!(app.thumbnail_window.is_empty());
    }

    #[test]
    fn thumbnail_hover_never_interrupts_drag_or_picks_under_a_card() {
        let (ctx, mut app) = test_app(1);
        app.files = vec!["a.png".into(), "b.png".into()];
        app.current = Some(0);
        app.slots[0].path = Some(app.files[0].clone());
        let center = pos2(600., 423.);
        let card = pos2(545., 728.);
        frame(&ctx, &mut app, vec![Event::PointerMoved(center)]);
        frame(&ctx, &mut app, vec![button(center, true)]);
        frame(&ctx, &mut app, vec![Event::PointerMoved(card)]);
        assert!(app.thumbnail_window.is_empty());
        assert!(app.drag.is_some());
        frame(&ctx, &mut app, vec![button(card, false)]);
        app.picker = true;
        let view = app.active().view;
        frame(&ctx, &mut app, vec![Event::PointerMoved(card)]);
        assert_eq!(app.thumbnail_window.len(), 2);
        frame(&ctx, &mut app, vec![button(card, true)]);
        assert!(app.drag.is_none());
        frame(&ctx, &mut app, vec![button(card, false)]);
        assert!(app.copied.is_none() && app.pending_sample.is_none());
        assert_eq!(app.active().view, view);
    }

    #[test]
    fn thumbnail_status_button_toggles_and_persists_without_window_drag() {
        let (ctx, mut app) = test_app(1);
        let path = std::env::temp_dir().join(format!(
            "imagei-strip-{}-{:?}.json",
            std::process::id(),
            std::thread::current().id()
        ));
        app.settings = settings::Store::isolated(path.clone());
        app.files = vec!["a.png".into(), "b.png".into()];
        app.current = Some(0);
        app.slots[0].path = Some(app.files[0].clone());
        frame(&ctx, &mut app, vec![]);
        let point = pos2(1180., 786.);
        for shown in [false, true] {
            frame(&ctx, &mut app, vec![Event::PointerMoved(point)]);
            frame(&ctx, &mut app, vec![button(point, true)]);
            let output = frame(&ctx, &mut app, vec![button(point, false)]);
            assert!(!output.viewport_output[&ViewportId::ROOT]
                .commands
                .iter()
                .any(|c| matches!(c, ViewportCommand::StartDrag)));
            assert_eq!(app.thumbnail_strip_enabled(), shown);
            assert_eq!(
                settings::Store::isolated(path.clone()).thumbnail_strip,
                shown
            );
            if !shown {
                assert!(app.thumbnail_requests.is_empty() && app.thumbnail_textures.is_empty());
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn thumbnail_wheel_does_not_change_main_image_or_zoom_and_arrows_recenter() {
        let (ctx, mut app) = test_app(1);
        app.files = (0..300)
            .map(|i| PathBuf::from(format!("非常长的中文文件名 作品版本 {i}.png")))
            .collect();
        app.current = Some(0);
        app.slots[0].path = Some(app.files[0].clone());
        let before = app.active().view;
        frame(&ctx, &mut app, vec![Event::PointerMoved(pos2(600., 786.))]);
        assert_eq!(app.thumbnail_window.len(), 11);
        frame(
            &ctx,
            &mut app,
            vec![
                Event::PointerMoved(pos2(600., 728.)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: vec2(0., -1.),
                    modifiers: Modifiers::default(),
                },
            ],
        );
        assert_eq!(app.thumbnail_center, Some(1));
        assert_eq!(app.current, Some(0));
        assert_eq!(app.active().view, before);
        assert!(app.thumbnail_failures.len() <= 11);
        app.navigate(-1);
        assert_eq!(app.current, Some(299));
        assert_eq!(app.thumbnail_center, None);
    }

    #[test]
    fn clicking_thumbnail_selects_its_file_without_dragging_the_window() {
        let (ctx, mut app) = test_app(1);
        app.files = (0..12)
            .map(|index| PathBuf::from(format!("photo-{index}.png")))
            .collect();
        app.current = Some(5);
        app.slots[0].path = Some(app.files[5].clone());
        app.thumbnail_failures.extend(app.files.iter().cloned());
        frame(&ctx, &mut app, vec![]);
        let position = pos2(822., 728.);
        frame(&ctx, &mut app, vec![Event::PointerMoved(position)]);
        frame(&ctx, &mut app, vec![button(position, true)]);
        let output = frame(&ctx, &mut app, vec![button(position, false)]);
        assert_eq!(app.current, Some(7));
        assert!(!output.viewport_output[&ViewportId::ROOT]
            .commands
            .iter()
            .any(|command| matches!(command, ViewportCommand::StartDrag)));
    }
}
