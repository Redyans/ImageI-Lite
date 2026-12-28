use super::*;
use egui::{
    pos2, vec2, Align2, Button, Color32 as Color, FontId, Key, Painter, PointerButton, Pos2, Rect,
    RichText, Sense, Stroke, StrokeKind, Ui, Vec2, ViewportCommand,
};

mod canvas;
mod integration;

// Each egui event loop owns its palette. Parallel headless renderers must
// not change the colors of a frame being painted on another thread.
thread_local! {
    static LIGHT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[derive(Clone, Copy)]
pub(super) struct Palette {
    ink: Color,
    muted: Color,
    top: Color,
    bar: Color,
    bg: Color,
    line: Color,
    blue: Color,
    selected: Color,
    hover: Color,
    close_hover: Color,
    brand_ink: Color,
    error: Color,
    drop: Color,
    split: Color,
    pub(super) checker_a: Color,
    pub(super) checker_b: Color,
}

pub(super) fn palette() -> Palette {
    if LIGHT.get() {
        Palette {
            ink: Color::from_rgb(34, 42, 54),
            muted: Color::from_rgb(91, 103, 119),
            top: Color::from_rgb(235, 239, 245),
            bar: Color::from_rgb(246, 248, 251),
            bg: Color::from_rgb(255, 255, 255),
            line: Color::from_rgb(199, 209, 221),
            blue: Color::from_rgb(0, 105, 190),
            selected: Color::from_rgb(212, 231, 248),
            hover: Color::from_rgb(228, 235, 243),
            close_hover: Color::from_rgb(196, 54, 69),
            brand_ink: Color::from_rgb(22, 48, 75),
            error: Color::from_rgb(177, 43, 54),
            drop: Color::from_rgb(0, 137, 100),
            split: Color::from_rgb(50, 59, 70),
            checker_a: Color::from_rgb(221, 226, 233),
            checker_b: Color::from_rgb(246, 248, 251),
        }
    } else {
        Palette {
            ink: Color::from_rgb(226, 231, 239),
            muted: Color::from_rgb(154, 164, 178),
            top: Color::from_rgb(27, 30, 36),
            bar: Color::from_rgb(35, 39, 46),
            bg: Color::from_rgb(19, 21, 25),
            line: Color::from_rgb(55, 60, 69),
            blue: Color::from_rgb(97, 187, 255),
            selected: Color::from_rgb(35, 74, 108),
            hover: Color::from_rgb(57, 64, 76),
            close_hover: Color::from_rgb(196, 54, 69),
            brand_ink: Color::from_rgb(18, 49, 77),
            error: Color::from_rgb(255, 112, 112),
            drop: Color::from_rgb(88, 225, 179),
            split: Color::WHITE,
            checker_a: Color::from_rgb(58, 58, 62),
            checker_b: Color::from_rgb(42, 42, 46),
        }
    }
}

pub(super) fn configure_style(ctx: &Context, light: bool) {
    LIGHT.set(light);
    let colors = palette();
    let fonts_dir =
        PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into()))
            .join("Fonts");
    for font_path in [
        "msyh.ttc",
        "msyh.ttf",
        "NotoSansCJK-Regular.ttc",
        "simsun.ttc",
    ] {
        if let Ok(bytes) = std::fs::read(fonts_dir.join(font_path)) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "windows-cjk".to_owned(),
                Arc::new(egui::FontData::from_owned(bytes)),
            );
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                if let Some(list) = fonts.families.get_mut(&family) {
                    list.insert(0, "windows-cjk".to_owned());
                }
            }
            ctx.set_fonts(fonts);
            break;
        }
    }

    ctx.style_mut(|style| {
        style.visuals = if light {
            egui::Visuals::light()
        } else {
            egui::Visuals::dark()
        };
        style.animation_time = 0.045;
        style.visuals.override_text_color = Some(colors.ink);
        style.visuals.panel_fill = colors.bg;
        style.visuals.extreme_bg_color = colors.bg;
        style.visuals.selection.bg_fill = colors.selected;
        style.visuals.window_fill = colors.bar;
        style.visuals.window_stroke = Stroke::new(1.0_f32, colors.line);
        style.visuals.menu_corner_radius = 7.into();
        style.visuals.widgets.inactive.weak_bg_fill = Color::TRANSPARENT;
        style.visuals.widgets.hovered.weak_bg_fill = colors.hover;
        style.visuals.widgets.active.weak_bg_fill = colors.selected;
        style.visuals.widgets.hovered.bg_stroke = Stroke::NONE;
        style.visuals.widgets.active.bg_stroke = Stroke::NONE;
        style.spacing.item_spacing = vec2(3., 4.);
        style.spacing.interact_size.y = 25.;
        style.spacing.button_padding = vec2(8., 3.);
        style.spacing.menu_margin = 6.into();
        style
            .text_styles
            .insert(egui::TextStyle::Button, FontId::proportional(13.));
    });
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    index: Option<usize>,
    button: PointerButton,
    last: Pos2,
}

fn dialog() -> rfd::FileDialog {
    let types: Vec<_> = IMAGE_EXTENSIONS.iter().map(|e| &e[1..]).collect();
    rfd::FileDialog::new().add_filter("图片", &types)
}

fn item(ui: &mut Ui, text: &str, shortcut: &str) -> bool {
    let clicked = ui.add(Button::new(text).shortcut_text(shortcut)).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

fn caption_drag(ui: &mut Ui, rect: Rect, name: &str) {
    if !rect.is_positive() {
        return;
    }
    let response = ui.interact(rect, ui.id().with(name), Sense::click_and_drag());
    if response.drag_started_by(PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    } else if response.double_clicked() {
        maximize(ui.ctx());
    }
}

fn maximize(ctx: &Context) {
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
}

fn caption_controls(ui: &mut Ui, bar: Rect) {
    let pen = Stroke::new(1.1_f32, palette().ink);
    for i in 0..3 {
        let rect = Rect::from_min_size(
            bar.right_top() - vec2((3 - i) as f32 * 44., 0.),
            vec2(44., bar.height()),
        );
        let resp = ui
            .interact(rect, ui.id().with(("caption", i)), Sense::click())
            .on_hover_text(match i {
                0 => "最小化到任务栏",
                1 if ui
                    .ctx()
                    .input(|input| input.viewport().maximized.unwrap_or(false)) =>
                {
                    "还原窗口"
                }
                1 => "最大化窗口",
                _ => "关闭并退出",
            });
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(
                rect,
                0,
                if i == 2 {
                    palette().close_hover
                } else {
                    palette().line
                },
            );
        }
        let c = rect.center();
        match i {
            0 => {
                p.line_segment([c - vec2(5., 0.), c + vec2(5., 0.)], pen);
            }
            1 => {
                let big = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
                let r = Rect::from_center_size(c, Vec2::splat(if big { 8. } else { 10. }));
                if big {
                    p.rect_stroke(r.translate(vec2(1.5, -1.5)), 1, pen, StrokeKind::Middle);
                }
                p.rect_stroke(
                    if big { r.translate(vec2(-1.5, 1.5)) } else { r },
                    1,
                    pen,
                    StrokeKind::Middle,
                );
            }
            _ => {
                for sign in [-1., 1.] {
                    let v = vec2(5., 5. * sign);
                    p.line_segment([c - v, c + v], pen);
                }
            }
        }
        if resp.clicked() {
            match i {
                0 => ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)),
                1 => maximize(ui.ctx()),
                _ => ui.ctx().send_viewport_cmd(ViewportCommand::Close),
            }
        }
    }
}

fn brand(p: &Painter, at: Pos2) {
    let rect = Rect::from_center_size(at, Vec2::splat(20.));
    p.rect_filled(rect, 5, palette().blue);
    let dark = palette().brand_ink;
    p.circle_filled(at + vec2(3.5, -3.5), 1.8, dark);
    p.add(egui::Shape::convex_polygon(
        vec![at + vec2(-7., 5.), at + vec2(-2., -4.), at + vec2(4., 5.)],
        dark,
        Stroke::NONE,
    ));
    p.add(egui::Shape::convex_polygon(
        vec![at + vec2(-1., 5.), at + vec2(4., 0.), at + vec2(7., 5.)],
        dark,
        Stroke::NONE,
    ));
    p.text(
        at + vec2(18., 0.),
        Align2::LEFT_CENTER,
        APP_NAME,
        FontId::proportional(14.),
        palette().ink,
    );
}

impl ImageApp {
    fn choose(&mut self, folder: bool) {
        let choice = if folder {
            rfd::FileDialog::new().pick_folder()
        } else {
            dialog().pick_file()
        };
        if let Some(path) = choice {
            self.open(path, folder);
        }
    }

    fn choose_compare(&mut self, append: bool) {
        if let Some(paths) = dialog().pick_files() {
            if append {
                self.add(paths, None);
            } else {
                self.compare(paths);
            }
        }
    }

    fn compare_menu(&mut self, ui: &mut Ui) {
        ui.set_min_width(222.);
        if ui.ctx().content_rect().height() < 480. {
            ui.spacing_mut().interact_size.y = 22.;
            ui.spacing_mut().item_spacing.y = 1.;
        }
        if item(ui, "选择图片对比…", "Ctrl+K") {
            self.choose_compare(false);
        }
        ui.menu_button("新建空画布", |ui| {
            ui.set_min_width(124.);
            for n in 2..=MAX_COMPARE {
                if item(ui, &format!("{n} 个画布"), "") {
                    self.reset_slots(n);
                }
            }
        });
        let active = self.comparing();
        ui.add_enabled_ui(active, |ui| {
            if item(ui, "添加图片…", "") {
                self.choose_compare(true);
            }
            if item(ui, "关闭选中图片", "Del") {
                self.clear_selected();
            }
        });
        ui.separator();

        let have_pair = self.slots.iter().filter(|s| s.path.is_some()).count() >= 2;
        ui.add_enabled_ui(have_pair, |ui| {
            for (mode, label, key) in [
                (Mode::Grid, "并排对比", "G"),
                (Mode::Blink, "A/B 切换", "B"),
                (Mode::Wipe, "滑动分割线", "W"),
                (Mode::Difference, "差异高亮", "D"),
            ] {
                if ui
                    .add(Button::selectable(self.compare_ui.mode == mode, label).shortcut_text(key))
                    .clicked()
                {
                    self.set_mode(mode);
                    ui.close();
                }
            }
            ui.menu_button("选择 A / B 画布", |ui| {
                ui.set_min_width(154.);
                for (i, s) in self.slots.iter().enumerate() {
                    if s.path.is_some() {
                        let side = if i == self.compare_ui.pair[0] {
                            "A"
                        } else if i == self.compare_ui.pair[1] {
                            "B"
                        } else {
                            " "
                        };
                        ui.label(format!(
                            "{side}    画布 {}   {}",
                            i + 1,
                            s.name().chars().take(17).collect::<String>()
                        ));
                    }
                }
                ui.separator();
                ui.add_enabled_ui(self.active().path.is_some(), |ui| {
                    if item(ui, "将选中画布设为 A", "") {
                        self.choose_side(0);
                    }
                    if item(ui, "将选中画布设为 B", "") {
                        self.choose_side(1);
                    }
                });
                if item(ui, "交换 A 和 B", "") {
                    self.compare_ui.pair.swap(0, 1);
                    if self.compare_ui.mode != Mode::Grid {
                        self.selected = self.compare_ui.pair[0];
                    }
                    self.clear_difference();
                }
            });
            ui.menu_button("差异增益", |ui| {
                for gain in [1, 2, 4, 8, 16] {
                    if ui
                        .selectable_label(self.compare_ui.gain == gain, format!("{gain} ×"))
                        .clicked()
                    {
                        self.compare_ui.gain = gain;
                        self.clear_difference();
                        ui.close();
                    }
                }
            });
        });
        ui.separator();
        ui.menu_button("画布排列", |ui| {
            ui.set_min_width(125.);
            for (mode, label) in [
                (LayoutMode::Auto, "自动网格"),
                (LayoutMode::Row, "单行排列"),
                (LayoutMode::Columns(1), "单列排列"),
                (LayoutMode::Columns(2), "2 列"),
                (LayoutMode::Columns(3), "3 列"),
                (LayoutMode::Columns(4), "4 列"),
            ] {
                if ui.selectable_label(self.layout == mode, label).clicked() {
                    self.set_mode(Mode::Grid);
                    self.layout = mode;
                    ui.close();
                }
            }
            ui.separator();
        });
        let mut sync = self.sync;
        if ui.checkbox(&mut sync, "同步视口与通道").changed() {
            self.toggle_sync();
            ui.close();
        }
        if active {
            if item(ui, "适应所有画布", "") {
                self.compare_ui.view.fit();
                for s in &mut self.slots {
                    s.view.fit();
                }
            }
            if item(ui, "退出对比", "Esc") {
                self.leave_compare();
            }
        }
    }

    fn title(&mut self, ctx: &Context) {
        egui::TopBottomPanel::top("title")
            .exact_height(36.)
            .frame(egui::Frame::NONE.fill(palette().top))
            .show(ctx, |ui| {
                let bar = ui.max_rect();
                let mark = Rect::from_min_size(bar.min, vec2(128., bar.height()));
                brand(ui.painter(), mark.left_center() + vec2(23., 0.));
                caption_drag(ui, mark, "brand");
                caption_controls(ui, bar);
                ui.horizontal_centered(|ui| {
                    ui.add_space(128.);
                    ui.spacing_mut().item_spacing.x = 1.;
                    egui::MenuBar::new().ui(ui, |ui| {
                        ui.spacing_mut().button_padding = vec2(9., 4.);
                        ui.spacing_mut().item_spacing.x = 2.;
                        ui.menu_button("文件", |ui| {
                            ui.set_min_width(208.);
                            if item(ui, "打开图片…", "Ctrl+O") {
                                self.choose(false);
                            }
                            if item(ui, "打开文件夹…", "Ctrl+Shift+O") {
                                self.choose(true);
                            }
                            ui.separator();
                            if item(ui, "快速预览文件…", "") {
                                self.pick_preview(ctx);
                            }
                            if item(ui, "快速预览文件夹…", "") {
                                self.pick_preview_folder(ctx);
                            }
                            ui.separator();
                            if item(ui, "退出", "Alt+F4") {
                                ctx.send_viewport_cmd(ViewportCommand::Close);
                            }
                        });
                        ui.menu_button("编辑", |ui| {
                            ui.set_min_width(134.);
                            ui.add_enabled_ui(self.active().path.is_some(), |ui| {
                                if item(ui, "复制当前路径", "") {
                                    if let Some(path) = &self.active().path {
                                        ctx.copy_text(path.display().to_string());
                                    }
                                }
                            });
                            ui.separator();
                            self.transforms(ui, true);
                        });
                        ui.menu_button("视图", |ui| {
                            ui.set_min_width(164.);
                            if ui
                                .add(Button::selectable(self.picker, "像素取色").shortcut_text("I"))
                                .clicked()
                            {
                                self.picker = !self.picker;
                                self.pending_sample = None;
                                ui.close();
                            }
                            ui.separator();
                            ui.add_enabled_ui(!self.comparing() && self.files.len() > 1, |ui| {
                                if item(ui, "上一张", "←") {
                                    self.navigate(-1);
                                }
                                if item(ui, "下一张", "→") {
                                    self.navigate(1);
                                }
                            });
                            ui.separator();
                            if self.playback.active()
                                && item(
                                    ui,
                                    if self.playback.paused() {
                                        "继续播放动图"
                                    } else {
                                        "暂停动图"
                                    },
                                    "空格",
                                )
                            {
                                self.playback.toggle();
                            }
                            let mut thumbnails = self.settings.thumbnail_strip;
                            if ui
                                .checkbox(&mut thumbnails, "缩略图栏")
                                .on_hover_text("单图浏览时，将鼠标移到底部显示缩略图，移开自动隐藏")
                                .changed()
                            {
                                self.set_thumbnail_strip(thumbnails);
                                ui.close();
                            }
                            ui.separator();
                            if item(ui, "适应窗口", "0") {
                                self.apply_view(View::fit);
                            }
                            if item(ui, "原始大小  100%", "F") {
                                self.apply_view(View::original);
                            }
                        });
                        ui.menu_button("对比", |ui| self.compare_menu(ui));
                        let settings = ui.menu_button("设置", |ui| {
                            ui.set_min_width(200.);
                            if item(ui, "设置…", "") {
                                self.settings_page = SettingsPage::General;
                                self.settings_open = true;
                            }
                            for (label, page) in [
                                ("资源缩略图…", SettingsPage::Shell),
                                ("空格预览…", SettingsPage::Quick),
                            ] {
                                if item(ui, label, "") {
                                    self.settings_page = page;
                                    self.settings_open = true;
                                    self.panel.initialized = false;
                                }
                            }
                            ui.separator();
                            self.startup_menu(ui);
                            ui.separator();
                            if item(ui, "设为默认看图应用…", "") {
                                match register_associations() {
                                    Ok(()) => {
                                        self.notice =
                                            "请在 Windows 默认应用中选择 Image I Lite".into();
                                        open_default_apps_settings();
                                    }
                                    Err(e) => self.notice = format!("注册失败 · {e}"),
                                }
                            }
                            if item(ui, "打开 Windows 默认应用…", "") {
                                open_default_apps_settings();
                            }
                        });
                        if settings.inner.is_none() {
                            // Read real registry state again when the menu next opens.
                            self.startup_status = None;
                        }
                        ui.menu_button("帮助", |ui| {
                            ui.set_min_width(235.);
                            ui.strong(APP_NAME);
                            ui.label("拖动图片平移，拖动空白处移动窗口");
                            ui.label("滚轮缩放 · 0 适应 · F 原始大小");
                            ui.label("1 – 6 切换通道 · 方向键翻图");
                            ui.label("拖入 2 – 9 张图片开始对比");
                            ui.label("Del 清空选中画布，原文件保留");
                            ui.label("B 切换 A/B 模式 · 按住空格查看另一张");
                            ui.label("W 分割 · D 差异 · G 并排");
                            ui.label("I 像素取色 · 单击复制 HEX");
                            ui.label("Esc 返回并排或退出对比");
                            ui.separator();
                            if item(ui, "关于 Image I Lite…", "") {
                                self.about_open = true;
                            }
                        });
                        let mut space = bar;
                        space.min.x = ui.next_widget_position().x;
                        space.max.x -= 132.;
                        caption_drag(ui, space, "caption");
                    });
                });
            });
    }

    fn startup_menu(&mut self, ui: &mut Ui) {
        use platform::startup::{self, State};
        let status = self
            .startup_status
            .get_or_insert_with(startup::status)
            .clone();
        match status {
            Ok(state) => {
                let mut enabled = state != State::Disabled;
                if ui
                    .checkbox(&mut enabled, "开机启动")
                    .on_hover_text("当前用户登录 Windows 后自动打开本工具，默认关闭")
                    .changed()
                {
                    match startup::set_enabled(enabled) {
                        Ok(()) => {
                            self.startup_status = Some(startup::status());
                            self.notice = if enabled {
                                "已启用开机启动"
                            } else {
                                "已关闭开机启动"
                            }
                            .into();
                        }
                        Err(error) => self.notice = format!("修改开机启动失败 · {error}"),
                    }
                }
                if state == State::Stale {
                    ui.label(RichText::new("启动项路径已变更").color(palette().muted));
                    if item(ui, "修复为当前程序路径", "") {
                        match startup::set_enabled(true) {
                            Ok(()) => {
                                self.startup_status = Some(startup::status());
                                self.notice = "已将开机启动更新为当前程序路径".into();
                            }
                            Err(error) => self.notice = format!("修复开机启动失败 · {error}"),
                        }
                    }
                }
            }
            Err(error) => {
                ui.add_enabled(false, egui::Checkbox::new(&mut false, "开机启动"));
                ui.label(RichText::new("无法读取启动项").color(palette().muted))
                    .on_hover_text(&error);
                if item(ui, "重新读取启动项", "") {
                    self.startup_status = Some(startup::status());
                }
            }
        }
    }

    fn settings_window(&mut self, ctx: &Context) {
        if !self.settings_open {
            return;
        }
        let mut open = self.settings_open;
        let mut selected_theme = None;
        egui::Window::new("设置")
            .id(egui::Id::new("application-settings"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_size(vec2(574., 340.))
            .show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 72.).clamp(380., 574.));
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(104.);
                        for (page, label) in [
                            (SettingsPage::General, "通用设置"),
                            (SettingsPage::Appearance, "界面与主题"),
                            (SettingsPage::Startup, "启动与常驻"),
                            (SettingsPage::Viewer, "图片预览"),
                            (SettingsPage::Shell, "资源缩略图"),
                            (SettingsPage::Quick, "空格预览"),
                        ] {
                            if ui
                                .selectable_label(self.settings_page == page, label)
                                .clicked()
                            {
                                self.settings_page = page;
                            }
                        }
                    });
                    ui.separator();
                    ui.vertical(|ui| match self.settings_page {
                        SettingsPage::Shell => self.explorer_page(ui, false),
                        SettingsPage::Quick => self.explorer_page(ui, true),
                        SettingsPage::General => {
                            ui.heading("通用设置");
                            ui.label("窗口与应用身份");
                            ui.label("本工具使用独立应用标识，并限制为单实例运行。");
                            ui.label("当前版本的第二次启动不会替换现有窗口中的图片。");
                            ui.add_space(12.);
                            if ui.button("关于 Image I Lite…").clicked() {
                                self.about_open = true;
                            }
                        }
                        SettingsPage::Appearance => {
                            ui.heading("界面与主题");
                            ui.label("应用模式");
                            for mode in settings::ThemeMode::ALL {
                                if ui
                                    .radio(self.settings.theme == mode, mode.label())
                                    .clicked()
                                {
                                    selected_theme = Some(mode);
                                }
                            }
                            ui.add_space(8.);
                            ui.label("跟随系统会检查 Windows 应用颜色模式并自动刷新。");
                            ui.label(format!("设置文件：{}", self.settings.path().display()));
                        }
                        SettingsPage::Startup => {
                            ui.heading("启动与常驻");
                            self.startup_menu(ui);
                            ui.label("最小化按钮保留在任务栏，关闭按钮会退出程序。");
                        }
                        SettingsPage::Viewer => {
                            ui.heading("图片预览");
                            ui.label(
                                "支持常用图片、JXL、JXR、QOI、KTX、KTX2、PVR、ASTC、相机 RAW 预览。单图播放 GIF、APNG、动态 WebP，空格暂停或继续。",
                            );
                            ui.label("对比画布最多 9 个。图片、预读和高清块使用有上限的内存缓存。");
                            ui.label("预览变换只作用于显示，不会写入或覆盖原图。");
                        }
                    });
                });
            });
        self.settings_open = open;
        if !open {
            self.panel.initialized = false;
        }
        if let Some(mode) = selected_theme {
            self.set_theme(ctx, mode);
        }
    }

    fn about_window(&mut self, ctx: &Context) {
        if !self.about_open {
            return;
        }
        let mut open = self.about_open;
        egui::Window::new("关于 Image I Lite")
            .id(egui::Id::new("about-image-i-lite"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.heading(APP_NAME);
                ui.label(format!("版本 {}", env!("CARGO_PKG_VERSION")));
                ui.separator();
                ui.label("Windows 离线图片预览与多图对比工具");
                ui.label("便携运行 · 无广告 · 不联网");
                ui.collapsing("扩展格式组件许可", |ui| {
                    ui.set_max_width((ctx.content_rect().width() - 110.).clamp(240., 440.));
                    egui::ScrollArea::vertical()
                        .max_height(155.)
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(include_str!("../assets/format-licenses.txt"))
                                    .wrap(),
                            );
                        });
                });
            });
        self.about_open = open;
    }

    fn transforms(&mut self, ui: &mut Ui, menu: bool) {
        for (name, action) in [
            ("左转", 0),
            ("右转", 1),
            ("水平翻转", 2),
            ("垂直翻转", 3),
            ("重置", 4),
        ] {
            let pressed = if menu {
                item(ui, name, "")
            } else {
                ui.button(name).clicked()
            };
            if pressed {
                self.apply_view(|v| match action {
                    0 => v.rotate(false),
                    1 => v.rotate(true),
                    2 => v.flip(true),
                    3 => v.flip(false),
                    _ => *v = View::default(),
                });
            }
        }
    }

    fn toolbar(&mut self, ctx: &Context) {
        egui::TopBottomPanel::top("tools")
            .exact_height(38.)
            .frame(egui::Frame::NONE.fill(palette().bar))
            .show(ctx, |ui| {
                let bar = ui.max_rect();
                ui.horizontal_centered(|ui| {
                    ui.add_space(10.);
                    ui.spacing_mut().item_spacing.x = 2.;
                    if bar.width() < 750. {
                        ui.spacing_mut().button_padding.x = 5.;
                    }
                    for (i, mode) in ChannelMode::ALL.into_iter().enumerate() {
                        let selected = self.active().channel == mode;
                        let text = RichText::new(mode.label()).color(if selected {
                            palette().ink
                        } else {
                            palette().muted
                        });
                        let response = ui.add(
                            Button::selectable(selected, text)
                                .corner_radius(5)
                                .min_size(vec2(26., 25.)),
                        );
                        if response
                            .on_hover_text(format!("{} 通道  ·  {}", mode.label(), i + 1))
                            .clicked()
                        {
                            self.set_channel(mode);
                        }
                    }
                    ui.add_space(5.);
                    ui.separator();
                    ui.add_space(5.);
                    if ui.button("适应").on_hover_text("适应窗口  ·  0").clicked() {
                        self.apply_view(View::fit);
                    }
                    if ui.button("100%").on_hover_text("原始大小  ·  F").clicked() {
                        self.apply_view(View::original);
                    }
                    ui.add_space(5.);
                    ui.separator();
                    ui.add_space(5.);
                    self.transforms(ui, false);
                    if bar.width() >= 738. {
                        ui.separator();
                        if ui
                            .add(Button::selectable(self.picker, "取色"))
                            .on_hover_text("原图像素取色  ·  I")
                            .clicked()
                        {
                            self.picker = !self.picker;
                            self.pending_sample = None;
                        }
                        if self.comparing() {
                            for (mode, name, key) in [
                                (Mode::Grid, "并排对比", "G"),
                                (Mode::Blink, "A/B 切换", "B"),
                                (Mode::Wipe, "滑动分割线", "W"),
                            ] {
                                if ui
                                    .add(Button::selectable(self.compare_ui.mode == mode, name))
                                    .on_hover_text(format!("{name}  ·  {key}"))
                                    .clicked()
                                {
                                    self.set_mode(mode);
                                }
                            }
                        }
                    }
                    let mut space = bar;
                    space.min.x = ui.next_widget_position().x;
                    caption_drag(ui, space, "tools-blank");
                });
            });
    }

    fn keys(&mut self, ctx: &Context) {
        if self.settings_open
            || self.about_open
            || egui::Popup::is_any_open(ctx)
            || ctx.wants_keyboard_input()
        {
            return;
        }
        let pressed = |key| ctx.input(|i| i.key_pressed(key));
        if ctx.input(|i| i.modifiers.ctrl) {
            if pressed(Key::O) {
                self.choose(ctx.input(|i| i.modifiers.shift));
            }
            if pressed(Key::K) {
                self.choose_compare(false);
            }
            return;
        }
        if !self.comparing()
            && pressed(Key::Space)
            && !ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(
                        e,
                        egui::Event::Key {
                            key: Key::Space,
                            repeat: true,
                            ..
                        }
                    )
                })
            })
        {
            self.playback.toggle();
        }
        if pressed(Key::I) {
            self.picker = !self.picker;
            self.pending_sample = None;
        }
        if self.comparing() {
            for (key, mode) in [
                (Key::G, Mode::Grid),
                (Key::B, Mode::Blink),
                (Key::W, Mode::Wipe),
                (Key::D, Mode::Difference),
            ] {
                if ctx.input(|i| {
                    i.key_pressed(key)
                        && !i
                            .events
                            .iter()
                            .any(|e| matches!(e,egui::Event::Key{key:k,repeat:true,..} if *k==key))
                }) {
                    self.set_mode(if self.compare_ui.mode == mode {
                        Mode::Grid
                    } else {
                        mode
                    });
                }
            }
            if self.compare_ui.mode == Mode::Blink {
                if pressed(Key::ArrowLeft) {
                    self.compare_ui.show_b = false;
                }
                if pressed(Key::ArrowRight) {
                    self.compare_ui.show_b = true;
                }
            }
        }
        if pressed(Key::Delete) {
            self.clear_selected();
        }
        if pressed(Key::Escape) {
            if self.compare_ui.mode != Mode::Grid {
                self.set_mode(Mode::Grid);
            } else if self.picker {
                self.picker = false;
                self.pending_sample = None;
            } else {
                self.leave_compare();
            }
        }
        if pressed(Key::ArrowLeft) {
            self.navigate(-1);
        }
        if pressed(Key::ArrowRight) {
            self.navigate(1);
        }
        if pressed(Key::Num0) {
            self.apply_view(View::fit);
        }
        if pressed(Key::F) {
            self.apply_view(View::original);
        }
        for (key, mode) in [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
        ]
        .into_iter()
        .zip(ChannelMode::ALL)
        {
            if pressed(key) {
                self.set_channel(mode);
            }
        }
    }

    pub(super) fn render(&mut self, ctx: &Context) {
        let light = self.settings.is_light();
        if light != self.light_theme {
            self.light_theme = light;
            configure_style(ctx, light);
            self.checker = viewport::checker_texture(ctx);
        }
        if self.last_trim.elapsed() >= Duration::from_secs(3) {
            self.loader.trim();
            self.tiles.trim();
            self.last_trim = Instant::now();
        }
        ctx.request_repaint_after(Duration::from_secs(3));
        self.max_side = ctx.input(|i| i.max_texture_side);
        if !self.startup.is_empty() {
            let paths = std::mem::take(&mut self.startup);
            self.drop_paths(paths, None);
        }
        self.poll(ctx);
        self.panel.poll(ctx, &mut self.notice);
        self.keys(ctx);
        self.play_frame(ctx);
        self.title(ctx);
        self.toolbar(ctx);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(palette().bg))
            .show(ctx, |ui| self.workspace(ui));
        self.settings_window(ctx);
        self.about_window(ctx);
    }
}

impl eframe::App for ImageApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.render(ctx);
    }
}

#[cfg(test)]
mod theme_tests {
    use super::*;

    #[test]
    fn dark_and_light_themes_update_all_shared_shell_tokens() {
        let ctx = Context::default();
        configure_style(&ctx, false);
        let dark = palette();
        std::thread::spawn(|| configure_style(&Context::default(), true))
            .join()
            .unwrap();
        assert_eq!(palette().bg, dark.bg);
        assert_eq!(ctx.style().visuals.panel_fill, dark.bg);
        assert_eq!(ctx.style().visuals.window_fill, dark.bar);
        assert_eq!(ctx.style().visuals.widgets.hovered.weak_bg_fill, dark.hover);
        assert_ne!(dark.ink, dark.bg);
        assert_ne!(dark.checker_a, dark.checker_b);

        configure_style(&ctx, true);
        let light = palette();
        assert_eq!(ctx.style().visuals.panel_fill, light.bg);
        assert_eq!(ctx.style().visuals.window_fill, light.bar);
        assert_eq!(
            ctx.style().visuals.widgets.hovered.weak_bg_fill,
            light.hover
        );
        assert_ne!(light.ink, light.bg);
        assert_ne!(light.checker_a, light.checker_b);
        assert_ne!(dark.top, light.top);
        assert_ne!(dark.selected, light.selected);
    }
}
