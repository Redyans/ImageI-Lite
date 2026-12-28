use super::*;
use crate::{integration::Action, platform::startup::State};

impl ImageApp {
    pub(super) fn pick_preview(&mut self, ctx: &Context) {
        let exts: Vec<_> = preview::GROUPS
            .iter()
            .flat_map(|(_, list)| list.iter().copied())
            .chain([
                "txt", "zip", "7z", "rar", "cab", "tar", "tgz", "tbz2", "txz", "tzst", "tar.gz",
                "tar.bz2", "tar.xz", "tar.zst",
            ])
            .collect();
        if let Some(file) = rfd::FileDialog::new()
            .set_title("快速预览文件")
            .add_filter("支持预览的文件", &exts)
            .pick_file()
        {
            self.notice = "正在启动快速预览…".into();
            self.panel.launch_file(ctx, file);
        }
    }

    pub(super) fn pick_preview_folder(&mut self, ctx: &Context) {
        if let Some(folder) = rfd::FileDialog::new()
            .set_title("快速预览文件夹")
            .pick_folder()
        {
            self.notice = "正在启动快速预览…".into();
            self.panel.launch_file(ctx, folder);
        }
    }

    pub(super) fn explorer_page(&mut self, ui: &mut Ui, quick: bool) {
        let ctx = ui.ctx().clone();
        if !self.panel.initialized && !self.panel.busy() {
            self.panel.submit(&ctx, Action::Inspect);
        }
        ui.horizontal(|ui| {
            ui.heading(if quick {
                "空格预览"
            } else {
                "资源缩略图"
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!self.panel.busy(), Button::new("重新检测"))
                    .clicked()
                {
                    self.panel.submit(&ctx, Action::Inspect);
                }
            });
        });
        ui.separator();
        let h = (ctx.content_rect().height() - 145.).clamp(200., 378.);
        egui::ScrollArea::vertical()
            .id_salt(("integration", quick))
            .max_height(h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add_enabled_ui(!self.panel.busy(), |ui| {
                    if quick {
                        self.space_options(ui);
                    } else {
                        self.shell_options(ui);
                    }
                });
                if !self.panel.message.is_empty() {
                    ui.add_space(6.);
                    ui.colored_label(palette().blue, &self.panel.message);
                }
            });
    }

    fn shell_options(&mut self, ui: &mut Ui) {
        let panel = &mut self.panel;
        ui.strong(&panel.diagnostic);
        ui.label("仅为资源管理器补充缩略图，保留双击打开方式和已有的可用处理器。");
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("推荐格式")
                .on_hover_text("选择设计与贴图、三维工程、游戏纹理、相机 RAW 和办公文档")
                .clicked()
            {
                panel.selected = preview::GROUPS[..5]
                    .iter()
                    .flat_map(|(_, ext)| ext.iter().map(|e| e.to_string()))
                    .collect();
            }
            if ui.button("全选").clicked() {
                panel.selected = preview::GROUPS
                    .iter()
                    .flat_map(|(_, ext)| ext.iter().map(|e| e.to_string()))
                    .collect();
            }
            if ui.button("清空选择").clicked() {
                panel.selected.clear();
            }
        });
        ui.add_space(4.);
        for &(name, exts) in preview::GROUPS {
            ui.label(RichText::new(name).color(palette().muted));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(4., 4.);
                for &ext in exts {
                    let selected = panel.selected.iter().any(|e| e == ext);
                    if ui
                        .selectable_label(selected, ext.to_ascii_uppercase())
                        .clicked()
                    {
                        if selected {
                            panel.selected.retain(|e| e != ext);
                        } else {
                            panel.selected.push(ext.into());
                        }
                    }
                }
            });
            ui.add_space(4.);
        }
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !panel.selected.is_empty(),
                    Button::new(format!("应用所选格式（{}）", panel.selected.len())),
                )
                .clicked()
            {
                panel.submit(ui.ctx(), Action::Shell(panel.selected.clone()));
            }
            if ui.button("关闭并恢复原处理器").clicked() {
                panel.submit(ui.ctx(), Action::Shell(Vec::new()));
            }
        });
        ui.label(RichText::new("应用时将组件写入当前用户目录。移动 EXE 后请重新应用。三维文件需有内嵌或同名预览图。").color(palette().muted));
    }

    fn space_options(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let mut active = preview::running();
        if self.panel.conflict {
            ui.colored_label(
                palette().error,
                "检测到 QuickLook 正在运行，同时启用可能会弹出两个窗口。建议先退出其中一个。",
            );
        }
        if ui
            .checkbox(&mut active, "启用空格预览服务")
            .on_hover_text("独立运行。关闭看图主窗口后仍可使用，右击托盘图标可退出")
            .changed()
        {
            self.panel.submit(&ctx, Action::Service(active));
        }
        ui.label("选中文件或文件夹，按空格置顶预览。再按空格或 Esc 关闭，Enter 打开原项目。");
        ui.label(
            RichText::new(
                "TXT、文件夹和压缩包可滚动浏览。仅列出当前文件夹或包内目录，预览有读取上限。",
            )
            .color(palette().muted),
        );
        ui.label(RichText::new("文档滚轮翻页，Ctrl + 滚轮缩放。点击动图或视频可暂停和继续。视频兼容性取决于系统解码器。").color(palette().muted));
        ui.add_space(4.);
        let mut opts = self.settings.quick;
        ui.checkbox(&mut opts.follow, "跟随文件选择和方向键");
        ui.checkbox(&mut opts.blur, "切换到其他窗口时关闭预览");
        ui.checkbox(&mut opts.cache, "优先显示 Windows 缓存缩略图");
        if ui.button("恢复预览偏好").clicked() {
            opts = settings::Quick::default();
        }
        if opts != self.settings.quick {
            match self.settings.set_quick(opts) {
                Ok(()) if active => self.panel.submit(&ctx, Action::Restart),
                Ok(()) => {
                    self.panel.message = self
                        .settings
                        .notice
                        .clone()
                        .unwrap_or_else(|| "已保存预览偏好".into())
                }
                Err(e) => self.panel.message = e,
            }
        }
        ui.separator();
        match self.panel.login.clone() {
            Some(Ok(state)) => {
                let mut enabled = state != State::Disabled;
                if ui.checkbox(&mut enabled, "空格预览开机启动").changed() {
                    self.panel.submit(&ctx, Action::Login(enabled));
                }
                if state == State::Stale && ui.button("启动路径已变化，修复为当前位置").clicked()
                {
                    self.panel.submit(&ctx, Action::Login(true));
                }
            }
            Some(Err(e)) => {
                ui.colored_label(palette().error, format!("无法读取预览启动项 · {e}"));
            }
            _ => {}
        }
        ui.label(
            RichText::new("只启动托盘服务。主窗口的开机启动独立设置。").color(palette().muted),
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("选取文件试用…")
                .on_hover_text("无需开启常驻服务")
                .clicked()
            {
                self.pick_preview(&ctx);
            }
            if ui
                .button("选取文件夹试用…")
                .on_hover_text("仅读取第一层目录")
                .clicked()
            {
                self.pick_preview_folder(&ctx);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_fit_both_pages_with_conflict_and_three_themes() {
        for scale in [1., 1.25, 1.5] {
            for size in [vec2(640., 420.), vec2(1200., 800.)] {
                let ctx = Context::default();
                let mut app = ImageApp::new(&ctx, vec![]);
                app.panel.initialized = true;
                app.panel.conflict = true;
                app.panel.login = Some(Ok(State::Stale));
                app.panel.diagnostic = "组件缺失或程序路径已变化，请重新应用缩略图设置".into();
                app.panel.message =
                    "已启用 3 种格式的缩略图，保留已有处理器（png、jpg、bmp）".into();
                app.settings_open = true;
                for mode in settings::ThemeMode::ALL {
                    app.settings.theme = mode;
                    configure_style(&ctx, mode.is_light());
                    for page in [SettingsPage::Shell, SettingsPage::Quick] {
                        app.settings_page = page;
                        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                        let mut visible = 0;
                        for _ in 0..4 {
                            let mut input = egui::RawInput {
                                screen_rect: Some(screen),
                                ..Default::default()
                            };
                            input
                                .viewports
                                .get_mut(&egui::ViewportId::ROOT)
                                .unwrap()
                                .native_pixels_per_point = Some(scale);
                            let output = ctx.run(input, |ctx| app.settings_window(ctx));
                            visible = output.shapes.len();
                        }
                        let bounds = ctx
                            .memory(|m| m.area_rect(egui::Id::new("application-settings")))
                            .unwrap();
                        assert!(
                            screen.expand(1.).contains_rect(bounds),
                            "scale={scale} size={size:?} bounds={bounds:?}"
                        );
                        assert!((ctx.pixels_per_point() - scale).abs() < 0.01 && visible > 10);
                        assert!(!app.panel.busy());
                    }
                }
            }
        }
    }
}
