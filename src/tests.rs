//! Application-level tests, using the real workers and egui texture manager without a window.
use super::*;
use image::{Rgba, RgbaImage};
use std::{
    fs, thread,
    time::{Duration, Instant},
};

struct Images(PathBuf);

impl Images {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "imagei-{}-{:?}",
            std::process::id(),
            thread::current().id()
        ));
        fs::create_dir(&path).unwrap();
        let files = Self(path);
        for n in 1..=4 {
            let alpha = if n == 1 { 128 } else { 255 };
            RgbaImage::from_pixel(n, 2, Rgba([11, 22, 33, alpha]))
                .save(files.file(n))
                .unwrap();
        }
        files
    }

    fn file(&self, n: u32) -> PathBuf {
        self.0.join(format!("样图 {n}.png"))
    }
}

impl Drop for Images {
    fn drop(&mut self) {
        for n in 1..=4 {
            let _ = fs::remove_file(self.file(n));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

fn settle(app: &mut ImageApp, ctx: &Context) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.scan.is_some() || app.slots.iter().any(|s| s.request.is_some()) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for background requests"
        );
        let ready = |a: &ImageApp| a.slots.iter().filter(|s| s.image.is_some()).count();
        let before = ready(app);
        app.poll(ctx);
        assert!(
            ready(app) <= before + 1,
            "multiple images uploaded in a single frame"
        );
        thread::sleep(Duration::from_millis(1));
    }
    for slot in &app.slots {
        assert!(slot.error.is_none(), "{}: {:?}", slot.name(), slot.error);
        assert_eq!(slot.image.is_some(), slot.path.is_some());
    }
}

fn widths(app: &ImageApp) -> Vec<usize> {
    app.slots
        .iter()
        .map(|s| s.image.as_ref().map_or(0, |image| image.size()[0]))
        .collect()
}

#[test]
fn targeted_drop_wraps_skips_occupied_slots_and_reuses_deleted_canvas() {
    let files = Images::new();
    let ctx = Context::default();
    let mut app = ImageApp::new(&ctx, vec![]);
    app.reset_slots(4);
    app.drop_paths(vec![files.file(4)], Some(0));
    app.drop_paths(vec![files.file(1), files.file(2), files.file(3)], Some(2));
    settle(&mut app, &ctx);
    assert_eq!(widths(&app), [4, 3, 1, 2]);
    assert_eq!(app.selected, 2);
    app.clear_selected();
    assert_eq!(widths(&app), [4, 3, 0, 2]);
    assert!(files.file(1).is_file());
    app.add(vec![files.file(4), files.file(3)], None);
    settle(&mut app, &ctx);
    assert_eq!(widths(&app), [4, 3, 4, 2, 3]);
}

#[test]
fn replacement_and_channel_changes_discard_outdated_results() {
    let files = Images::new();
    let ctx = Context::default();
    let mut app = ImageApp::new(&ctx, vec![files.file(3), files.file(2)]);
    app.clear_selected();
    app.drop_paths(vec![files.file(4)], Some(0));
    app.drop_paths(vec![files.file(1)], Some(0));
    app.set_channel(ChannelMode::Alpha);
    app.set_channel(ChannelMode::Rgb);
    settle(&mut app, &ctx);
    assert_eq!(widths(&app), [1, 2]);
    assert!(app
        .slots
        .iter()
        .all(|s| s.channel == ChannelMode::Rgb && !s.transparent));
    app.set_channel(ChannelMode::Rgba);
    settle(&mut app, &ctx);
    assert!(app.active().transparent);
    assert!(!app.slots[1].transparent);
}

#[test]
fn rejoining_sync_copies_active_view_and_channel_then_exit_keeps_selection() {
    let files = Images::new();
    let ctx = Context::default();
    let mut app = ImageApp::new(&ctx, vec![files.file(1), files.file(2)]);
    app.apply_view(|view| view.rotate(true));
    let rotated = app.active().view;
    assert_ne!(rotated, View::default());
    assert_eq!(app.slots[1].view, rotated);
    app.toggle_sync();
    app.selected = 1;
    app.apply_view(|view| view.flip(true));
    app.set_channel(ChannelMode::Red);
    assert_eq!(app.slots[0].view, rotated);
    assert_ne!(app.active().view, rotated);
    assert_eq!(app.slots[0].channel, ChannelMode::Rgba);
    app.toggle_sync();
    settle(&mut app, &ctx);
    assert_eq!(app.slots[0].view, app.active().view);
    assert_eq!(app.slots[0].channel, ChannelMode::Red);
    assert!(!app.slots[0].transparent);
    app.leave_compare();
    settle(&mut app, &ctx);
    assert_eq!(widths(&app), [2]);
    assert_eq!(app.current, Some(1));
}

#[test]
fn opening_single_or_folder_scans_images_and_navigation_wraps() {
    let files = Images::new();
    let ctx = Context::default();
    let mut app = ImageApp::new(&ctx, vec![files.file(4)]);
    settle(&mut app, &ctx);
    assert_eq!(
        app.files,
        (1..=4).map(|n| files.file(n)).collect::<Vec<_>>()
    );
    assert_eq!(app.current, Some(3));
    app.navigate(1);
    settle(&mut app, &ctx);
    assert_eq!(widths(&app), [1]);
    app.navigate(-1);
    settle(&mut app, &ctx);
    assert_eq!(widths(&app), [4]);
    app.drop_paths(vec![files.0.clone()], None);
    settle(&mut app, &ctx);
    assert_eq!(widths(&app), [1]);
    assert_eq!(app.current, Some(0));
}
#[test]
fn rapid_navigation_and_overlay_diff_keep_current_pixels() {
    let files = Images::new();
    let ctx = Context::default();
    let mut app = ImageApp::new(&ctx, vec![files.file(1)]);
    settle(&mut app, &ctx);
    for _ in 0..31 {
        app.navigate(1);
    }
    settle(&mut app, &ctx);
    assert_eq!(widths(&app), [4]);
    assert_eq!(app.current, Some(3));
    app.compare(vec![files.file(4), files.file(1), files.file(2)]);
    settle(&mut app, &ctx);
    app.selected = 2;
    app.choose_side(0);
    app.set_mode(Mode::Difference);
    assert_eq!(app.compare_ui.pair, [2, 1]);
    app.ensure_diff();
    let end = Instant::now() + Duration::from_secs(3);
    while app.compare_ui.diff.request.is_some() {
        assert!(Instant::now() < end);
        app.poll(&ctx);
        thread::sleep(Duration::from_millis(1));
    }
    assert!(app.compare_ui.diff.pixels.as_ref().unwrap().get_pixel(0, 0)[0] > 100);
    app.set_mode(Mode::Wipe);
    assert!(app.compare_ui.diff.image.is_none());
    app.apply_view(|v| v.rotate(true));
    let rotated = app.compare_ui.view;
    app.set_mode(Mode::Blink);
    assert_eq!(app.compare_ui.view, rotated);
    assert_eq!(app.active().view, View::default());
    app.clear_selected();
    assert_eq!(app.compare_ui.mode, Mode::Grid);
    assert!(app.slots[2].path.is_none());
}

#[test]
fn pixel_after_rotation_and_mirror_comes_from_original_rgba() {
    let files = Images::new();
    let ctx = Context::default();
    let mut app = ImageApp::new(&ctx, vec![files.file(1)]);
    settle(&mut app, &ctx);
    app.set_channel(ChannelMode::Alpha);
    settle(&mut app, &ctx);
    assert_eq!(
        app.tiles.sample(&app.slots[0], 0, 1),
        Some([11, 22, 33, 128])
    );
    let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(608., 444.));
    let size = egui::vec2(125., 83.);
    let mut view = View::default();
    for _ in 0..4 {
        for _ in 0..2 {
            let rect = view.aligned(canvas, size, 1.25);
            let p = view.screen_at(rect, egui::vec2(77.5, 39.5) / size);
            assert_eq!(tiles::pixel(view, rect, p, size), Some((77, 39)));
            view.flip(true);
        }
        view.rotate(true);
    }
}

#[test]
fn bmp_on_demand_at_gigapixel_dimensions() {
    use std::io::{Seek, SeekFrom, Write};
    let folder = Images::new();
    let path = folder.0.join("gigapixel.bmp");
    let (w, h) = (32768u32, 32768u32);
    let mut hd = [0u8; 54];
    hd[..2].copy_from_slice(b"BM");
    for (offset, n) in [
        (2, 54 + w * h * 3),
        (10, 54),
        (14, 40),
        (18, w),
        (22, h),
        (28, 24),
    ] {
        hd[offset..offset + 4].copy_from_slice(&n.to_le_bytes());
    }
    hd[26] = 1;
    let mut file = fs::File::create(&path).unwrap();
    // Mark sparse before extending: create a 3 GiB logical surface, no multi-GB allocation.
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            f: *mut std::ffi::c_void,
            code: u32,
            input: *const u8,
            input_size: u32,
            out: *mut u8,
            out_size: u32,
            returned: *mut u32,
            overlap: *mut std::ffi::c_void,
        ) -> i32;
    }
    let mut returned = 0;
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            0x900c4,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        drop(file);
        fs::remove_file(path).unwrap();
        return;
    }
    file.write_all(&hd).unwrap();
    file.set_len(54 + (w as u64) * (h as u64) * 3).unwrap();
    let (x, y) = (20555u32, 11111u32);
    file.seek(SeekFrom::Start(
        54 + ((h - y - 1) as u64 * w as u64 + x as u64) * 3,
    ))
    .unwrap();
    file.write_all(&[3, 7, 231]).unwrap();
    drop(file);
    let thumbnail = large::thumbnail(&path, 128, &std::sync::atomic::AtomicBool::new(false))
        .unwrap()
        .unwrap();
    assert_eq!(thumbnail.dimensions(), (128, 128));
    let ctx = Context::default();
    let mut app = ImageApp::new(&ctx, vec![path.clone()]);
    settle(&mut app, &ctx);
    assert_eq!(app.active().dimensions, (w, h));
    assert!(app.active().source.is_some());
    assert!(app.active().image.as_ref().unwrap().size()[0] <= 1536);
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let pixel = app.tiles.sample(&app.slots[0], x, y);
        app.tiles.finish(&app.loader, &mut app.next_id);
        app.poll(&ctx);
        if let Some(pixel) = pixel {
            assert_eq!(pixel, [231, 7, 3, 255]);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{:?}",
            app.tiles.error(&app.slots[0])
        );
        thread::sleep(Duration::from_millis(2));
    }
    drop(app);
    fs::remove_file(path).unwrap();
}
#[test]
fn neighbor_order_tracks_direction_wraps_and_deduplicates() {
    let ctx = Context::default();
    let mut app = ImageApp::new(&ctx, vec![]);
    let files: Vec<PathBuf> = (0..6).map(|i| format!("{i}.png").into()).collect();
    app.files = files.clone();
    app.current = Some(0);
    assert_eq!(app.neighbors(1), [1, 2, 5, 4].map(|i| files[i].clone()));
    assert_eq!(app.neighbors(-1), [5, 4, 1, 2].map(|i| files[i].clone()));
    app.files.truncate(2);
    assert_eq!(app.neighbors(-1), vec![files[1].clone()]);
}

#[test]
fn progressive_preview_precedes_final_and_cached_image_is_reusable() {
    let files = Images::new();
    let ctx = Context::default();
    let path = files.file(1);
    image::GrayImage::new(2500, 1600).save(&path).unwrap();
    let loader = Loader::new(&ctx);
    loader.load(1, path.clone(), ChannelMode::Rgba, 8192);
    let deadline = Instant::now() + Duration::from_secs(10);
    let next = || loop {
        if let Some(event) = loader.poll() {
            break event;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(1));
    };
    let Event::Preview(1, p) = next() else {
        panic!("initial preview missing")
    };
    assert_eq!(p.dimensions, (2500, 1600));
    assert_eq!(p.colors.size[0], 1024);
    let Event::Image(1, Ok(first)) = next() else {
        panic!("final image missing")
    };
    assert_eq!(first.colors.size, [2500, 1600]);
    loader.load(2, path, ChannelMode::Red, 8192);
    let Event::Image(2, Ok(hit)) = next() else {
        panic!("cache miss")
    };
    assert!(Arc::ptr_eq(&hit.pixels, &first.pixels));
}
#[test]
fn prefetch_actually_decodes_all_four_neighbors() {
    let files = Images::new();
    RgbaImage::new(5, 1).save(files.file(5)).unwrap();
    let ctx = Context::default();
    let mut app = ImageApp::new(&ctx, vec![files.file(3)]);
    settle(&mut app, &ctx);
    let deadline = Instant::now() + Duration::from_secs(4);
    while !(1..=5).all(|n| app.loader.contains(&files.file(n))) {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.current, Some(2));
    assert_eq!(app.slots.len(), 1);
    fs::remove_file(files.file(5)).unwrap();
}

#[test]
fn folder_thumbnail_jobs_are_lazy_bounded_and_hidden_in_comparison() {
    let files = Images::new();
    let ctx = Context::default();
    let mut app = ImageApp::new(&ctx, vec![]);
    app.open(files.0.clone(), true);
    settle(&mut app, &ctx);
    assert!(app.thumbnail_strip_enabled());

    let visible: Vec<_> = (0..app.files.len()).collect();
    app.sync_thumbnail_requests(&visible);
    // Select before polling. Its thumbnail could be queued, running, or ready.
    let old = app.thumbnail_requests[&app.files[2]];
    app.select_file(2);
    assert!(!app.thumbnail_requests.contains_key(&app.files[2]));
    app.sync_thumbnail_requests(&visible);
    assert_ne!(app.thumbnail_requests[&app.files[2]], old);
    let deadline = Instant::now() + Duration::from_secs(6);
    while !app.thumbnail_requests.is_empty() {
        assert!(Instant::now() < deadline, "thumbnail decode timed out");
        app.poll(&ctx);
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(app.thumbnail_textures.len(), visible.len());
    assert!(app.thumbnail_textures.iter().all(|thumbnail| {
        thumbnail.texture.size()[0] <= 128 && thumbnail.texture.size()[1] <= 128
    }));

    app.select_file(2);
    settle(&mut app, &ctx);
    assert_eq!(app.current, Some(2));
    app.compare(vec![files.file(1), files.file(2)]);
    assert!(!app.thumbnail_strip_enabled());
    assert!(app.thumbnail_requests.is_empty());
    assert!(app.thumbnail_textures.is_empty());
    app.open(files.file(1), false);
    settle(&mut app, &ctx);
    assert!(app.thumbnail_strip_enabled());
}

#[test]
fn thumbnail_large_folder_limits_jobs_and_discards_obsolete_results() {
    let files = Images::new();
    for n in 5..=300 {
        fs::copy(files.file(1), files.file(n)).unwrap();
    }
    let ctx = Context::default();
    let mut app = ImageApp::new(&ctx, vec![files.file(1)]);
    settle(&mut app, &ctx);
    assert_eq!(app.files.len(), 300);
    let frame = |app: &mut ImageApp| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1440., 800.),
                )),
                focused: true,
                events: vec![egui::Event::PointerMoved(egui::pos2(720., 786.))],
                ..Default::default()
            },
            |ctx| app.render(ctx),
        );
    };
    frame(&mut app);
    assert_eq!(app.thumbnail_window.len(), 13);
    assert_eq!(
        app.thumbnail_requests.len() + app.thumbnail_textures.len(),
        13
    );
    for center in (20..280).step_by(20) {
        app.thumbnail_center = Some(center);
        frame(&mut app);
        assert_eq!(app.thumbnail_window.len(), 13);
        assert!(app
            .thumbnail_requests
            .keys()
            .all(|p| app.thumbnail_window.iter().any(|&i| &app.files[i] == p)));
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    while !app.thumbnail_requests.is_empty() {
        assert!(Instant::now() < deadline);
        app.poll(&ctx);
        thread::sleep(Duration::from_millis(1));
    }
    for &i in &app.thumbnail_window {
        assert!(app
            .thumbnail_textures
            .iter()
            .any(|t| t.path == app.files[i]));
    }
    assert!(app.thumbnail_texture_bytes <= THUMBNAIL_TEXTURE_BYTES);
    assert!(app.thumbnail_textures.len() <= THUMBNAIL_TEXTURE_ITEMS);
    assert!(!app.loader.contains(&app.files[260]));
    app.settings.thumbnail_strip = false;
    frame(&mut app);
    assert!(app.thumbnail_requests.is_empty() && app.thumbnail_window.is_empty());
    app.settings.thumbnail_strip = true;
    frame(&mut app);
    assert_eq!(app.thumbnail_window.len(), 13);
    drop(app);
    for n in 5..=300 {
        fs::remove_file(files.file(n)).unwrap();
    }
}

#[test]
fn tiled_diff_and_full_resolution_pixel_are_exact() {
    let files = Images::new();
    let ctx = Context::default();
    let a = RgbaImage::from_pixel(2512, 96, Rgba([12, 13, 14, 115]));
    a.save(files.file(1)).unwrap();
    let mut b = a.clone();
    b.put_pixel(2201, 54, Rgba([201, 13, 14, 115]));
    b.save(files.file(2)).unwrap();
    let mut app = ImageApp::new(&ctx, vec![files.file(1), files.file(2)]);
    settle(&mut app, &ctx);
    assert!(app.slots.iter().all(|s| s.source.is_some()));
    app.set_mode(Mode::Difference);
    app.ensure_diff();
    let end = Instant::now() + Duration::from_secs(8);
    while app.compare_ui.diff.request.is_some() {
        assert!(Instant::now() < end);
        app.poll(&ctx);
        thread::sleep(Duration::from_millis(1));
    }
    let src = app.compare_ui.diff.source.as_ref().unwrap();
    let zone = src
        .region([2200, 54, 2, 1], &std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    assert_eq!(zone.get_pixel(0, 0)[0], 14);
    assert_eq!(zone.get_pixel(1, 0)[0], 255);
    let v = app.slots[1]
        .source
        .as_ref()
        .unwrap()
        .region([2201, 54, 1, 1], &std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    assert_eq!(*v.get_pixel(0, 0), *b.get_pixel(2201, 54));
}
#[test]
fn embedded_application_icon_is_valid_and_has_transparency() {
    let icon = super::application_icon();
    assert_eq!((icon.width, icon.height), (256, 256));
    assert_eq!(icon.rgba.len(), 256 * 256 * 4);
    assert!(icon.rgba.chunks_exact(4).any(|p| p[3] == 0));
    assert!(icon.rgba.chunks_exact(4).any(|p| p[3] == 255));
}
