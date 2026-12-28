// Standalone MSVC test. No global keyboard hook, tray icon, file selection,
// real shell registration, or input injection is involved in this executable.
// cl /nologo /std:c++17 /utf-8 /EHsc /MT /O2 quick\quick_tests.cpp /Fotarget\quick_tests.obj /Fetarget\quick_tests.exe /link user32.lib shell32.lib gdi32.lib msimg32.lib ole32.lib oleaut32.lib uuid.lib advapi32.lib
#include "quick.cpp"
#include <cassert>
#include <cstdio>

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
int main() {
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
    assert(calls == frees);
    DestroyWindow(hwnd);
    std::puts("PASS: focus filters, formats, local storage, premultiplied BGRA, zoom, drag, PDF, cancellation, cache, ownership");
}
