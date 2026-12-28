// Standalone MSVC test. No global keyboard hook, tray icon, file selection,
// real shell registration, or input injection is involved in this executable.
// cl /nologo /std:c++17 /utf-8 /EHsc /MT /O2 quick\quick_tests.cpp /Fotarget\quick_tests.obj /Fetarget\quick_tests.exe /link user32.lib shell32.lib gdi32.lib msimg32.lib ole32.lib oleaut32.lib uuid.lib advapi32.lib
#include "quick.cpp"
#include <cassert>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <chrono>

namespace {
std::atomic<int> calls{}, frees{}, canceled{};
std::atomic<bool> hold{};
}
extern "C" int quick_decode(const wchar_t*, int edge, int page, int, int cache,
                            unsigned char** out, int* width, int* height, int* pages) {
    ++calls;
    if (page == 100) {
        while (hold) Sleep(1);
    }
    if (edge < 1) return 0;
    *width = *height = 1;
    *pages = cache ? 1 : 8;
    *out = new unsigned char[4]{255, 0, 64, 128};
    return 1;
}
extern "C" int quick_animation(const wchar_t* name, int side, unsigned char** out, int* w, int* h) {
    static thread_local int left{};
    if (!side) { left = 0; return 0; }
    if (name) left = 2;
    if (!left) return 0;
    ++calls;
    *w = *h = 1;
    *out = new unsigned char[4]{0, 0, 255, 255};
    return 40 * left--;
}
extern "C" void quick_cancel_decode() { ++canceled; }
extern "C" void quick_free(unsigned char* data, int w, int h) {
    assert(w == 1 && h == 1);
    ++frees;
    delete[] data;
}

template <class P> void until(P predicate) {
    auto start = GetTickCount64();
    while (!predicate()) {
        assert(GetTickCount64() - start < 3000);
        Sleep(1);
    }
}
// Optional arguments are distinct absolute paths to local TXT, directory
// and ZIP samples. Measure the live reader pipeline after selection lookup.
void benchmark(HWND hwnd, int argc, wchar_t** argv) {
    auto owner = CreateWindowExW(0,L"STATIC",L"",WS_POPUP|WS_VISIBLE,0,0,600,400,nullptr,nullptr,
                                 GetModuleHandleW(nullptr),nullptr);
    assert(owner && argc >= 3);
    Preview view;
    view.window = target = hwnd;
    view.owner = owner;
    view.service = true;
    view.flags = cached;
    view.theme = colors(0);
    view.pipeline.bind(hwnd);
    SetWindowLongPtrW(hwnd,GWLP_USERDATA,reinterpret_cast<LONG_PTR>(&view));
    using Clock = std::chrono::steady_clock;
    const auto initialCalls = calls.load();
    std::vector<std::vector<double>> times(argc);
    for (int repeat = 0; repeat <= 21; ++repeat) {
        for (int i = 1; i < argc; ++i) {
            WIN32_FILE_ATTRIBUTE_DATA attrs{};
            assert(localEntry(argv[i], attrs));
            assert((attrs.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) || quick_read::isText(argv[i]) ||
                quick_archive::detail::format(argv[i]) == quick_archive::detail::Format::Zip);
            assert(view.path != argv[i]);
            auto start = Clock::now();
            view.show(argv[i]);
            while (view.loading) {
                MSG msg{};
                assert(GetMessageW(&msg, hwnd, imageReady, imageReady) > 0);
                if (auto result = view.pipeline.takeResult(msg.wParam != 0)) view.loaded(*result);
            }
            assert(view.reader.data && !view.image && !view.movie && !view.pdf);
            auto dc = GetDC(hwnd);
            auto r = view.bounds();
            auto mem = view.buffer.ensure(dc, r.right, r.bottom);
            assert(mem);
            view.draw(mem);
            BitBlt(dc,0,0,r.right,r.bottom,mem,0,0,SRCCOPY);
            GdiFlush();
            ReleaseDC(hwnd,dc);
            double t = std::chrono::duration<double,std::milli>(Clock::now()-start).count();
            if (repeat) times[i].push_back(t);
            else std::printf("case %d first %.2f ms, items %zu, lines %zu, size %ld x %ld\n",
                i,t,view.reader.data->items.size(),view.reader.data->lines.size(),r.right,r.bottom);
            assert(initialCalls == calls);
        }
    }
    for (int i = 1; i < argc; ++i) {
        auto& v = times[i];
        std::sort(v.begin(),v.end());
        std::printf("case %d: n=%zu median %.2f ms p95 %.2f ms max %.2f ms\n",
            i,v.size(),v[10],v[19],v.back());
    }
    view.hide();
    target = nullptr;
    SetWindowLongPtrW(hwnd,GWLP_USERDATA,0);
    DestroyWindow(owner);
}

int wmain(int argc, wchar_t** argv) {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    // All window tests run on a private, never displayed desktop.
    auto name = L"ImageIQuickTest" + std::to_wstring(GetCurrentProcessId());
    auto previous = GetThreadDesktop(GetCurrentThreadId());
    HDESK desk = CreateDesktopW(name.c_str(), nullptr, nullptr, 0, GENERIC_ALL, nullptr);
    assert(desk && SetThreadDesktop(desk));
    assert(!eligibleKey('A', false) && !eligibleKey('A', true));
    assert(!eligibleKey(VK_RETURN, false) && eligibleKey(VK_SPACE, false));
    assert(eligibleKey(VK_LEFT, true) && eligibleKey(VK_ESCAPE, true));
    assert(!eligibleKey(VK_SUBTRACT, false) && eligibleKey(VK_ADD, true));
    assert(!focusedView(nullptr));
    assert(previewable(L"美术 图像.HEIF") && previewable(L"a.vrm"));
    assert(previewable(L"绘画.eps") && previewable(L"maya.MB"));
    for (auto ext : {L".JXL",L".jxr",L".qoi",L".ktx",L".KTX2",L".pvr",L".astc",
            L".CR2",L".cr3",L".nef",L".arw",L".dng",L".raf",L".apng",L".webp",L".GIF",
            L".docx",L".xlsx",L".pptm",L".PPT",L".xls",L".doc"}) assert(previewable(wstring(L"预览") + ext));
    for (auto ext : {L".webm",L".WMV",L".flv",L".ts",L".m2ts",L".mpg",L".mpeg",L".3gp",L".vob",L".MXF"})
        assert(isMovie(ext) && previewable(wstring(L"video") + ext));
    assert(!isMovie(L".xlsx") && isOffice(L".XLSX") && canAnimate(L".PNG"));
    assert(!previewable(L"sample.max.exe") && !previewable(L"sample.bat"));
    assert(!localDrive(L"\\\\host\\share\\demo.png") && !localDrive(L"C:\\a.png:hidden"));
    auto slice = visibleSlice(-30000, 64000, 2000, 0, 800);
    assert(slice.first == 937 && slice.count == 26 && slice.origin == -16 && slice.size == 832);
    assert(visibleSlice(1200, 2048, 1024, 0, 800).count == 0);
    assert(visibleSlice(-4096, 4096, 256, 0, 800).count == 0);
    assert(visibleSlice(-2048, 8192, 1, 0, 800).count == 1);
    wchar_t file[MAX_PATH]{};
    assert(GetModuleFileNameW(nullptr, file, MAX_PATH) > 0);
    assert(localDrive(file));
    // The test decoder needs a local, previewable file but never reads its bytes.
    namespace fs = std::filesystem;
    auto root = fs::temp_directory_path() / (L"ImageI 临时 " + std::to_wstring(GetCurrentProcessId()));
    assert(fs::create_directory(root));
    auto photo = root / L"样本.jpg";
    std::ofstream(photo).put('x');
    wcscpy_s(file, photo.c_str());
    auto hwnd = CreateWindowExW(0, L"STATIC", L"", WS_POPUP, 0, 0, 960, 600, nullptr, nullptr,
                                GetModuleHandleW(nullptr), nullptr);
    assert(hwnd);
    {
        Preview view;
        view.window = hwnd;
        view.pipeline.bind(hwnd);
        view.theme = colors(0);
        view.image = decode({1, file, 100, 0, 0, false});
        assert(view.image && view.image->pages == 8);
        DIBSECTION section{};
        assert(GetObjectW(view.image->handle, sizeof(section), &section));
        const auto* bgra = static_cast<unsigned char*>(section.dsBm.bmBits);
        assert(bgra && bgra[0] == 32 && !bgra[1] && bgra[2] == 128 && bgra[3] == 128);
        assert(frees == 1);
        view.wheel(120, {480, 300}, false);
        assert(view.zoom > 1.15 && view.zoom < 1.17);
        view.dragging = true;
        view.move({40, 35});
        assert(view.offsetX > 39 && view.dragMoved);
        view.reset();
        assert(view.zoom == 1. && view.offsetX == 0. && !view.dragging);
        view.pdf = true; view.pages = 4;
        view.path = file;
        view.wheel(-120, {480, 300}, false);
        assert(view.page == 1);
        view.wheel(-1200, {480, 300}, false);
        assert(view.page == 3);
        view.wheel(360, {480, 300}, false);
        assert(view.page == 0);
        view.wheel(120, {480, 300}, false);
        assert(view.page == 0);
        view.pipeline.cancel();
    }
    {
        Pipeline jobs;
        jobs.bind(hwnd);
        auto count = calls.load();
        hold = true;
        jobs.load({0, file, 1024, 100}, false);
        until([&] { return calls.load() > count; });
        for (int page = 1; page <= 90; ++page) jobs.load({0, file, 1024, page}, false);
        hold = false;
        std::optional<Result> latest;
        until([&] { latest = jobs.takeResult(false); return latest.has_value(); });
        assert(latest->image && latest->request.page == 90 && jobs.current(latest->request));
        assert(calls == count + 2);
        jobs.load({0, file, 256, 90}, false);
        assert(!jobs.current(latest->request));
        until([&] { latest = jobs.takeResult(false); return latest.has_value(); });
        assert(latest->image && calls == count + 2);
        jobs.load({0, file, 1024, 0}, true);
        std::optional<Result> fast;
        until([&] { fast = jobs.takeResult(true); return fast.has_value(); });
        assert(fast->image && fast->request.cacheOnly && fast->request.side == 256);
        until([&] { latest = jobs.takeResult(false); return latest.has_value(); });
        assert(latest->image && !latest->request.cacheOnly);
        jobs.cancel();
        assert(!jobs.current(latest->request));
        assert(canceled >= 90);
    }
    {
        Request first{1, L"动画.gif", 512};
        auto one = decode(first);
        first.nextFrame = true;
        auto two = decode(first);
        assert(one && two && one->delay == 80 && two->delay == 40);
        assert(!decode(first));
        Preview p;
        p.window = hwnd;
        p.animation = first;
        p.image = one;
        p.pending = two;
        p.toggleFrame();
        p.frameDue();
        assert(p.paused && p.image == one);
        p.toggleFrame();
        assert(!p.paused && p.image == two && !p.pending);
        p.stopAnimation();
        assert(!p.animation.id);
    }
    for (auto ext : {L".TXT",L".zip",L".rar",L".7z",L".tar.gz",L".tar.xz",L".cab"})
        assert(previewable(wstring(L"预览") + ext));
    assert(!previewable(L"预览.zip.cmd"));
    auto txt = root / L"中文 测试.TXT";
    std::atomic<unsigned> generation{1};
    auto read = [&](std::string bytes) {
        std::ofstream(txt, std::ios::binary).write(bytes.data(), bytes.size());
        return quick_read::load(txt.wstring(), false, generation, 1);
    };
    auto content = read(u8"\ufeff甲\t乙\r\n中文\r三\nA");
    assert(content->lines.size() == 4 && content->lines[0] == L"甲   乙" && content->lines[1] == L"中文");
    assert(read("\xff\xfe\x2d\x4e\x87\x65")->lines[0] == L"中文");
    assert(read("\xfe\xff\x4e\x2d\x65\x87")->lines[0] == L"中文");
    assert(read("\xd6\xd0\xce\xc4")->lines[0] == L"中文");
    assert(read("")->lines.empty() && !read(std::string("abc\0d",5))->note.empty());
    assert(!quick_read::load(txt.wstring(), false, generation, 2));
    auto many = read(std::string(20000, '\n'));
    assert(many->lines.size() == quick_read::maxLines && !many->note.empty());
    auto longLine = read(std::string(quick_read::maxText-1,'a') + u8"你好");
    assert(longLine->encoding == L"UTF-8" && longLine->lines[0].size() == quick_read::maxText-1);
    assert(!longLine->note.empty());
    auto subdir = root / L"目录.mp4";
    assert(fs::create_directory(subdir));
    assert(quick_read::load(subdir.wstring(), true, generation, 1)->items.empty());
    std::ofstream(subdir / L"内层.txt").put('x');
    auto folder = quick_read::load(root.wstring(), true, generation, 1);
    assert(folder->items.size() == 3 && folder->items[0].folder && folder->items[0].name == L"目录.mp4");
    auto archive = root / L"空.zip";
    std::ofstream(archive, std::ios::binary).write("PK\x05\x06",4).write(std::string(18,0).data(),18);
    {
        auto blocker = CreateWindowExW(WS_EX_TOPMOST, L"STATIC", L"Explorer", WS_POPUP | WS_VISIBLE,
            0,0,1000,700,nullptr,nullptr,GetModuleHandleW(nullptr),nullptr);
        assert(blocker);
        SetActiveWindow(blocker);
        SetFocus(blocker);
        auto focus = GetFocus();
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST);
        Preview view;
        view.window = target = hwnd;
        view.owner = blocker;
        view.service = true;
        view.flags = cached;
        view.theme = colors(0);
        view.pipeline.bind(hwnd);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(&view));
        auto checkOrder = [&] {
            assert(IsWindowVisible(hwnd) && (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_TOPMOST));
            for (auto h = GetWindow(hwnd, GW_HWNDPREV); h; h = GetWindow(h, GW_HWNDPREV))
                assert(h != blocker);
            assert(GetFocus() == focus);
        };
        auto load = [&](const fs::path& path) {
            view.show(path.wstring());
            until([&] {
                auto r = view.pipeline.takeResult(false);
                if (r) view.loaded(*r);
                return !view.loading;
            });
            assert(view.reader.data && !view.image && !view.movie && !view.pdf);
            checkOrder();
        };
        int before = calls;
        load(txt);
        assert(view.reader.isText());
        auto display = GetDC(hwnd);
        auto dc = view.buffer.ensure(display, 1100, 750);
        assert(dc);
        for (auto dpi : {96,120,144}) {
            for (auto mode : {0,light,systemTheme}) {
                view.reader.draw(dc, {1,39,959,559}, colors(mode), dpi);
                assert(view.reader.limit > 0 && view.reader.rows.size() > 1000);
                assert(view.reader.wheel(-120,false) && view.reader.first == 3);
                assert(view.reader.wheel(120,true) && view.reader.fontSize == 18);
                assert(view.reader.scroll(INT_MAX) && view.reader.first == view.reader.limit);
                view.reader.resetPosition();
            }
        }
        ReleaseDC(hwnd, display);
        SetWindowPos(blocker, HWND_TOPMOST, 0,0,0,0,SWP_NOMOVE|SWP_NOSIZE|SWP_NOACTIVATE);
        view.show(txt.wstring());
        checkOrder();
        SetWindowPos(hwnd, HWND_NOTOPMOST, 0,0,0,0,SWP_NOMOVE|SWP_NOSIZE|SWP_NOACTIVATE);
        Preview::onEvent(nullptr,EVENT_SYSTEM_FOREGROUND,GetDesktopWindow(),0,0,0,0);
        checkOrder();
        load(subdir);
        assert(view.reader.isFolder() && view.reader.data->items.size() == 1);
        load(root);
        assert(view.reader.isFolder() && view.reader.data->items.size() == 4);
        load(archive);
        assert(view.reader.data->kind == quick_read::Kind::Archive && view.reader.data->note == L"空压缩包");
        assert(calls == before && !view.pipeline.takeResult(true));
        view.show(txt.wstring());
        view.show(root.wstring());
        load(subdir);
        assert(view.reader.isFolder() && view.reader.data->items.size() == 1);
        view.flags |= blur;
        Preview::onEvent(nullptr, EVENT_SYSTEM_FOREGROUND, GetDesktopWindow(),0,0,0,0);
        assert(!IsWindowVisible(hwnd) && !view.reader.data && !previewActive);
        target = nullptr;
        SetWindowLongPtrW(hwnd,GWLP_USERDATA,0);
        DestroyWindow(blocker);
    }
    fs::remove(txt);
    fs::remove(archive);
    fs::remove(subdir / L"内层.txt");
    fs::remove(subdir);
    std::puts("PASS: text encodings, limits, folder routing, ZIP, zoom and scroll, three DPI and themes, topmost and focus");
    if (argc > 1) benchmark(hwnd, argc, argv);
    assert(calls == frees);
    DestroyWindow(hwnd);
    assert(SetThreadDesktop(previous));
    CloseDesktop(desk);
    fs::remove(photo);
    fs::remove(root);
    std::puts("PASS: focus filters, formats, local storage, premultiplied BGRA, zoom, drag, PDF, cancellation, cache, ownership");
}
