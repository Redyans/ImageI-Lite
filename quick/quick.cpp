// Native, non-activating preview for Explorer. No image, COM or filesystem
// work is performed by the keyboard hook. Only the focused file pane qualifies.
#define WIN32_LEAN_AND_MEAN
#define UNICODE
#define _UNICODE
#define NOMINMAX
#include <windows.h>
#include <windowsx.h>
#include <shellapi.h>
#include <shlobj.h>
#include <exdisp.h>
#include <shlguid.h>
#include <mfplay.h>
#include <wrl/client.h>
#include <algorithm>
#include <atomic>
#include <cmath>
#include <condition_variable>
#include <deque>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <thread>
#include "reader.h"

extern "C" int quick_decode(const wchar_t*, int, int, int, int, unsigned char**, int*, int*, int*);
extern "C" int quick_animation(const wchar_t*, int, unsigned char**, int*, int*);
extern "C" void quick_cancel_decode();
extern "C" void quick_free(unsigned char*, int, int);

namespace {
using Microsoft::WRL::ComPtr;
using std::wstring;
constexpr wchar_t listenerClass[] = L"Redyans.ImageILite.QuickListener.v1";
constexpr wchar_t readyProperty[] = L"Redyans.ImageILite.Ready.v1";
constexpr wchar_t popupClass[] = L"Redyans.ImageILite.QuickPreview.v1";
constexpr int follow = 1, blur = 2, light = 4, cached = 8, systemTheme = 16;
enum : UINT {
    keyEvent = WM_APP + 21, selectionReady, imageReady, trayEvent, stopEvent, videoEvent
};
constexpr UINT_PTR selectionTimer = 94, frameTimer = 95, raiseTimer = 96;
constexpr size_t maxBytes = 32 * 1024 * 1024;
constexpr int maxSide = 2560;

bool hasClass(HWND window, PCWSTR name) {
    wchar_t buffer[96];
    return window && GetClassNameW(window, buffer, ARRAYSIZE(buffer)) && !wcscmp(buffer, name);
}
bool desktop(HWND window) {
    return hasClass(window, L"Progman") || hasClass(window, L"WorkerW");
}
HWND focusedView(HWND frame) {
    if (!frame || !(desktop(frame) || hasClass(frame, L"CabinetWClass") ||
                    hasClass(frame, L"ExploreWClass"))) return nullptr;
    GUITHREADINFO info{sizeof(info)};
    if (!GetGUIThreadInfo(GetWindowThreadProcessId(frame, nullptr), &info) ||
        info.hwndCaret || info.hwndCapture ||
        (info.flags & (GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_INMOVESIZE))) return nullptr;
    HWND focus = info.hwndFocus;
    if (!focus || GetAncestor(focus, GA_ROOT) != frame ||
        !(hasClass(focus, L"DirectUIHWND") || hasClass(focus, L"SysListView32") ||
          hasClass(focus, L"SHELLDLL_DefView"))) return nullptr;
    for (HWND cursor = focus; cursor && cursor != frame; cursor = GetParent(cursor)) {
        if (hasClass(cursor, L"SHELLDLL_DefView") && IsWindowVisible(cursor)) return cursor;
    }
    return nullptr;
}

bool bareKey() {
    for (int vk : {VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN})
        if (GetAsyncKeyState(vk) & 0x8000) return false;
    return true;
}
bool arrow(DWORD vk) { return vk >= VK_LEFT && vk <= VK_DOWN; }
bool exposureKey(DWORD vk) {
    return vk == VK_OEM_PLUS || vk == VK_ADD || vk == VK_OEM_MINUS || vk == VK_SUBTRACT;
}
bool eligibleKey(DWORD vk, bool showing) {
    return vk == VK_SPACE || (showing && (vk == VK_ESCAPE || vk == VK_RETURN ||
               arrow(vk) || exposureKey(vk)));
}

// The hook owns a separate message pump. Even a slow printer/video codec,
// shell query or repaint must not delay system keyboard dispatch.
std::atomic<HWND> target{}, activeOwner{};
std::atomic<bool> previewActive{}, useExposure{};
LRESULT CALLBACK keyboard(int code, WPARAM msg, LPARAM data) {
    if (code == HC_ACTION && data) {
        const auto& event = *reinterpret_cast<const KBDLLHOOKSTRUCT*>(data);
        DWORD vk = event.vkCode;
        static DWORD held{};
        if (!(event.flags & LLKHF_INJECTED) && held && held == vk) {
            if (event.flags & LLKHF_UP) held = 0;
            return 1;
        }
        if (msg == WM_KEYDOWN && !(event.flags & LLKHF_INJECTED) &&
            eligibleKey(vk, previewActive) && (!exposureKey(vk) || useExposure) && bareKey()) {
            HWND owner = GetForegroundWindow();
            if ((vk == VK_SPACE || owner == activeOwner) && focusedView(owner) &&
                PostMessageW(target, keyEvent, vk, reinterpret_cast<LPARAM>(owner)) &&
                !arrow(vk)) {
                held = vk;
                return 1;
            }
        }
    }
    return CallNextHookEx(nullptr, code, msg, data);
}

class KeyboardPump {
    std::thread worker;
    DWORD threadId{};
    bool installed{};
public:
    bool start() {
        HANDLE ready = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        if (!ready) return false;
        worker = std::thread([this, ready] {
            MSG msg{};
            threadId = GetCurrentThreadId();
            PeekMessageW(&msg, nullptr, 0, 0, PM_NOREMOVE);
            HHOOK hook = SetWindowsHookExW(WH_KEYBOARD_LL, keyboard, GetModuleHandleW(nullptr), 0);
            installed = hook != nullptr;
            SetEvent(ready);
            if (!hook) return;
            while (GetMessageW(&msg, nullptr, 0, 0) > 0) DispatchMessageW(&msg);
            UnhookWindowsHookEx(hook);
        });
        WaitForSingleObject(ready, INFINITE);
        CloseHandle(ready);
        return installed;
    }
    ~KeyboardPump() {
        if (worker.joinable()) {
            if (installed) PostThreadMessageW(threadId, WM_QUIT, 0, 0);
            worker.join();
        }
    }
};

// One queued value per stage. Navigation overwrites pending work; sequence
// checks also reject results that were already inside an external decoder.
template<class T> class Mailbox {
    std::mutex lock;
    std::condition_variable changed;
    std::optional<T> next;
    bool closed{};
public:
    void put(T value) {
        std::lock_guard guard(lock);
        if (closed) return;
        next = std::move(value);
        changed.notify_one();
    }
    bool take(T& result) {
        std::unique_lock guard(lock);
        changed.wait(guard, [this] { return closed || next.has_value(); });
        if (closed) return false;
        result = std::move(*next);
        next.reset();
        return true;
    }
    void close() {
        std::lock_guard guard(lock);
        closed = true;
        next.reset();
        changed.notify_one();
    }
};
struct Apartment {
    HRESULT hr = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    ~Apartment() { if (SUCCEEDED(hr)) CoUninitialize(); }
};

struct Selection {
    HWND owner{}, view{};
    unsigned id{};
    wstring path;
};
wstring viewSelection(IDispatch* dispatch, HWND expected) {
    ComPtr<IServiceProvider> provider;
    ComPtr<IShellBrowser> browser;
    ComPtr<IShellView> view;
    ComPtr<IFolderView2> folder;
    ComPtr<IShellItemArray> selected;
    ComPtr<IShellItem> item;
    HWND actual{};
    DWORD count{};
    // On Windows 11 each tab can share the same top-level HWND. Match the
    // focused view itself; never take the first IWebBrowserApp in a frame.
    if (!dispatch || FAILED(dispatch->QueryInterface(IID_PPV_ARGS(&provider))) ||
        FAILED(provider->QueryService(SID_STopLevelBrowser, IID_PPV_ARGS(&browser))) ||
        FAILED(browser->QueryActiveShellView(&view)) || !view ||
        FAILED(view->GetWindow(&actual)) || actual != expected ||
        FAILED(view.As(&folder)) || FAILED(folder->GetSelection(FALSE, &selected)) ||
        !selected || FAILED(selected->GetCount(&count)) || count != 1 ||
        FAILED(selected->GetItemAt(0, &item)) || !item) return {};
    PWSTR path{};
    if (FAILED(item->GetDisplayName(SIGDN_FILESYSPATH, &path)) || !path) return {};
    wstring value(path);
    CoTaskMemFree(path);
    return value;
}
wstring selectedPath(const Selection& request) {
    ComPtr<IShellWindows> windows;
    if (FAILED(CoCreateInstance(CLSID_ShellWindows, nullptr, CLSCTX_ALL, IID_PPV_ARGS(&windows))))
        return {};
    if (desktop(request.owner)) {
        VARIANT location{}, root{};
        location.vt = VT_I4;
        location.lVal = CSIDL_DESKTOP;
        long handle{};
        ComPtr<IDispatch> dispatch;
        if (FAILED(windows->FindWindowSW(&location, &root, SWC_DESKTOP, &handle,
                                        SWFO_NEEDDISPATCH, &dispatch))) return {};
        return viewSelection(dispatch.Get(), request.view);
    }
    long count{};
    if (FAILED(windows->get_Count(&count))) return {};
    VARIANT index{};
    index.vt = VT_I4;
    for (; index.lVal < count; ++index.lVal) {
        ComPtr<IDispatch> dispatch;
        ComPtr<IWebBrowserApp> browser;
        SHANDLE_PTR handle{};
        if (FAILED(windows->Item(index, &dispatch)) || !dispatch || FAILED(dispatch.As(&browser)) ||
            FAILED(browser->get_HWND(&handle)) || reinterpret_cast<HWND>(handle) != request.owner) continue;
        auto value = viewSelection(dispatch.Get(), request.view);
        if (!value.empty()) return value;
    }
    return {};
}

bool localDrive(const wstring& path) {
    size_t i = path.compare(0, 4, L"\\\\?\\") == 0 ? 4 : 0;
    if (path.size() < i + 3 || path[i+1] != L':' || path[i+2] != L'\\' ||
        path.find(L':', i+2) != wstring::npos) return false;
    wchar_t root[] = {path[i], L':', L'\\', 0};
    auto drive = GetDriveTypeW(root);
    return drive == DRIVE_FIXED || drive == DRIVE_REMOVABLE || drive == DRIVE_RAMDISK;
}
bool localEntry(const wstring& path, WIN32_FILE_ATTRIBUTE_DATA& attrs) {
    constexpr DWORD skip = FILE_ATTRIBUTE_REPARSE_POINT |
        FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_RECALL_ON_OPEN;
    return localDrive(path) && GetFileAttributesExW(path.c_str(), GetFileExInfoStandard, &attrs) &&
        !(attrs.dwFileAttributes & skip);
}

bool isMovie(PCWSTR ext) {
    for (auto type : {L".mp4",L".mov",L".m4v",L".avi",L".mkv",L".webm",L".wmv",L".flv",
                      L".ts",L".m2ts",L".mpg",L".mpeg",L".3gp",L".vob",L".mxf"})
        if (!_wcsicmp(ext, type)) return true;
    return false;
}
bool isOffice(PCWSTR ext) {
    for (auto type : {L".doc",L".docx",L".docm",L".xls",L".xlsx",L".xlsm",L".ppt",L".pptx",L".pptm"})
        if (!_wcsicmp(ext, type)) return true;
    return false;
}
bool canAnimate(PCWSTR ext) {
    return !_wcsicmp(ext, L".gif") || !_wcsicmp(ext, L".png") ||
           !_wcsicmp(ext, L".apng") || !_wcsicmp(ext, L".webp");
}
bool readOnlyPreview(const wstring& path) {
    return quick_read::isText(path) || quick_archive::supports(path);
}
bool previewable(const wstring& path) {
    if (readOnlyPreview(path)) return true;
    auto dot = path.rfind(L'.');
    if (dot == wstring::npos || dot + 7 < path.size()) return false;
    const auto* ext = path.c_str() + dot;
    if (isOffice(ext) || isMovie(ext) || canAnimate(ext)) return true;
    for (auto allowed : {L".jpg",L".jpeg",L".jfif",L".jpe",L".bmp",
            L".jxl",L".jxr",L".qoi",L".ktx",L".ktx2",L".pvr",L".astc",
            L".cr2",L".cr3",L".nef",L".arw",L".dng",L".raf",
            L".ico",L".tif",L".tiff",L".tga",L".hdr",L".exr",L".dds",L".psd",L".psb",L".pdf",
            L".max",L".ma",L".mb",L".blend",L".fbx",L".obj",L".glb",L".vrm",L".eps",L".ai",L".svg",
            L".heic",L".heif",L".avif"})
        if (!_wcsicmp(ext, allowed)) return true;
    return false;
}

struct Request {
    unsigned id{};
    wstring path;
    int side{}, page{}, exposure{};
    bool cacheOnly{}, nextFrame{};
};
struct Bitmap {
    HBITMAP handle{};
    int width{}, height{}, pages{1}, delay{};
    size_t bytes() const { return size_t(width) * height * 4; }
    ~Bitmap() { if (handle) DeleteObject(handle); }
};
using Image = std::shared_ptr<Bitmap>;
struct Result {
    Request request;
    Image image;
    std::shared_ptr<quick_read::Content> content;
};
struct Pixels {
    unsigned char* data{};
    int width{}, height{};
    ~Pixels() { if (data) quick_free(data, width, height); }
};
Image decode(const Request& job) {
    Pixels pixels;
    int pages{1};
    int delay{};
    const auto dot = job.path.rfind(L'.');
    if (!job.cacheOnly && dot != wstring::npos && canAnimate(job.path.c_str() + dot)) {
        delay = quick_animation(job.nextFrame ? nullptr : job.path.c_str(), job.side,
                                &pixels.data, &pixels.width, &pixels.height);
    }
    if (!delay && (job.nextFrame || !quick_decode(job.path.c_str(), job.side, job.page,
            job.exposure, job.cacheOnly, &pixels.data, &pixels.width, &pixels.height, &pages))) return {};
    if (!pixels.data ||
        pixels.width < 1 || pixels.height < 1 || pixels.width > maxSide || pixels.height > maxSide)
        return {};
    auto result = std::make_shared<Bitmap>();
    BITMAPINFO info{};
    auto& header = info.bmiHeader;
    header.biSize = sizeof(header);
    header.biWidth = result->width = pixels.width;
    header.biHeight = -(result->height = pixels.height);
    header.biPlanes = 1;
    header.biBitCount = 32;
    result->pages = std::max(1, pages);
    result->delay = delay;
    void* buffer{};
    result->handle = CreateDIBSection(nullptr, &info, DIB_RGB_COLORS, &buffer, nullptr, 0);
    if (!result->handle || !buffer) return {};
    auto* out = static_cast<unsigned char*>(buffer);
    auto* in = pixels.data;
    for (size_t i = 0, n = result->bytes(); i < n; i += 4) {
        unsigned a = in[i + 3];
        out[i]     = static_cast<unsigned char>((in[i + 2] * a + 127) / 255);
        out[i + 1] = static_cast<unsigned char>((in[i + 1] * a + 127) / 255);
        out[i + 2] = static_cast<unsigned char>((in[i] * a + 127) / 255);
        out[i + 3] = static_cast<unsigned char>(a);
    }
    return result;
}

class Pipeline {
    Mailbox<Selection> selections;
    Mailbox<Request> low, high;
    std::thread selector, thumbnail, full;
    std::atomic<unsigned> selectionId{}, imageId{};
    HWND window{};
    // Send only a wake-up to the HWND. Payloads never cross the Windows
    // message boundary, and a delayed UI can retain at most two bitmaps.
    std::mutex resultLock;
    std::optional<Selection> selectionResult;
    std::optional<Result> lowResult, highResult;
    void post(Selection value) {
        std::lock_guard guard(resultLock);
        if (!current(value)) return;
        selectionResult = std::move(value);
        PostMessageW(window, selectionReady, 0, 0);
    }
    void post(Result value) {
        std::lock_guard guard(resultLock);
        if (!current(value.request)) return;
        bool lowRes = value.request.cacheOnly;
        (lowRes ? lowResult : highResult) = std::move(value);
        PostMessageW(window, imageReady, lowRes, 0);
    }
    void selectLoop() {
        Apartment apartment;
        Selection query;
        while (selections.take(query)) {
            if (query.id != selectionId) continue;
            query.path = selectedPath(query);
            // Reject unknown regular files here, without touching disk in the hook or UI.
            if (!query.path.empty() && !previewable(query.path)) {
                WIN32_FILE_ATTRIBUTE_DATA attrs{};
                if (!localEntry(query.path, attrs) || !(attrs.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY))
                    query.path.clear();
            }
            if (query.id == selectionId) post(std::move(query));
        }
    }
    struct Entry {
        Request request;
        WIN32_FILE_ATTRIBUTE_DATA attrs;
        Image image;
        bool matches(const Request& q, const WIN32_FILE_ATTRIBUTE_DATA& file) const {
            return request.path == q.path && request.page == q.page &&
                request.exposure == q.exposure && request.side >= q.side &&
                attrs.nFileSizeHigh == file.nFileSizeHigh && attrs.nFileSizeLow == file.nFileSizeLow &&
                CompareFileTime(&attrs.ftLastWriteTime, &file.ftLastWriteTime) == 0;
        }
    };
    void decodeLoop(Mailbox<Request>& mailbox) {
        // A background decoder can use WinRT and initializes its own apartment
        // inside quick_decode. Never force it into the Explorer STA.
        std::deque<Entry> cache;
        size_t used{};
        Request job;
        while (mailbox.take(job)) {
            if (&mailbox == &high && !job.nextFrame) quick_animation(nullptr, 0, nullptr, nullptr, nullptr);
            if (job.path.empty()) { cache.clear(); used = 0; continue; }
            if (job.id != imageId) continue;
            WIN32_FILE_ATTRIBUTE_DATA attrs{};
            Image image;
            if (job.nextFrame) {
                // A stream already owns the file. Do not query or cache it per frame.
                image = decode(job);
            } else if (localEntry(job.path, attrs) && job.id == imageId) {
                const bool folder = (attrs.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
                if (folder || readOnlyPreview(job.path)) {
                    if (!job.cacheOnly) {
                        auto content = quick_read::load(job.path, folder, imageId, job.id);
                        post(Result{std::move(job), {}, std::move(content)});
                    }
                    continue;
                }
                if (!previewable(job.path)) {
                    if (!job.cacheOnly) post(Result{std::move(job), {}});
                    continue;
                }
                auto found = std::find_if(cache.begin(), cache.end(),
                    [&](auto& item) { return item.matches(job, attrs); });
                if (found != cache.end()) image = found->image;
                else {
                    image = decode(job);
                    if (image && !image->delay && !job.cacheOnly && job.id == imageId) {
                        while (!cache.empty() && (cache.size() >= 6 || used + image->bytes() > maxBytes)) {
                            used -= cache.front().image->bytes();
                            cache.pop_front();
                        }
                        used += image->bytes();
                        cache.push_back({job, attrs, image});
                    }
                }
            }
            if (job.id == imageId && (image || !job.cacheOnly))
                post(Result{std::move(job), std::move(image)});
        }
    }
public:
    std::optional<Selection> takeSelection() {
        std::lock_guard guard(resultLock);
        auto result = std::move(selectionResult);
        selectionResult.reset();
        return result;
    }
    std::optional<Result> takeResult(bool cacheOnly) {
        std::lock_guard guard(resultLock);
        auto& currentResult = cacheOnly ? lowResult : highResult;
        auto result = std::move(currentResult);
        currentResult.reset();
        return result;
    }
    void bind(HWND hwnd) { window = hwnd; }
    void select(HWND owner, HWND view) {
        if (!selector.joinable()) selector = std::thread([this] { selectLoop(); });
        selections.put({owner, view, ++selectionId});
    }
    void load(Request query, bool preferCache) {
        query.id = ++imageId;
        quick_cancel_decode();
        if (preferCache && previewable(query.path) && !readOnlyPreview(query.path) && query.page == 0 && query.exposure == 0) {
            if (!thumbnail.joinable()) thumbnail = std::thread([this] { decodeLoop(low); });
            auto thumbnailRequest = query;
            thumbnailRequest.cacheOnly = true;
            thumbnailRequest.side = 256;
            low.put(std::move(thumbnailRequest));
        }
        if (!full.joinable()) full = std::thread([this] { decodeLoop(high); });
        high.put(std::move(query));
    }
    void advance(Request request) {
        if (!current(request)) return;
        request.nextFrame = true;
        high.put(std::move(request));
    }
    bool current(const Selection& s) const { return s.id == selectionId; }
    bool current(const Request& q) const { return q.id == imageId; }
    void cancel() {
        ++selectionId;
        ++imageId;
        quick_cancel_decode();
        {
            std::lock_guard guard(resultLock);
            selectionResult.reset();
            lowResult.reset();
            highResult.reset();
        }
        high.put({});
        low.put({});
    }
    ~Pipeline() {
        cancel();
        selections.close(); high.close(); low.close();
        for (auto* worker : {&selector, &thumbnail, &full}) if (worker->joinable()) worker->join();
    }
};

// MFPlay is resolved only on an explicit click. A Windows N installation
// without the media components can still launch the viewer normally.
struct PlaybackEvents final : IMFPMediaPlayerCallback {
    std::atomic<ULONG> references{1};
    HWND window;
    UINT serial;
    PlaybackEvents(HWND h, UINT token) : window(h), serial(token) {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id, void** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (id != __uuidof(IUnknown) && id != __uuidof(IMFPMediaPlayerCallback)) return E_NOINTERFACE;
        *out = static_cast<IMFPMediaPlayerCallback*>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++references; }
    ULONG STDMETHODCALLTYPE Release() override {
        auto n = --references;
        if (!n) delete this;
        return n;
    }
    void STDMETHODCALLTYPE OnMediaPlayerEvent(MFP_EVENT_HEADER* event) override {
        if (!event) return;
        PostMessageW(window, videoEvent, serial, FAILED(event->hrEvent) ?
                     MFP_EVENT_TYPE_ERROR : event->eEventType);
    }
};

struct Video {
    HMODULE library{};
    HWND screen{};
    UINT serial{};
    bool paused{}, failed{};
    ComPtr<IMFPMediaPlayer> player;
    void stop() {
        ++serial;
        if (player) {
            player->Shutdown();
            player.Reset();
        }
        if (screen) DestroyWindow(screen);
        screen = nullptr;
        paused = failed = false;
    }
    void toggle(HWND window, RECT area, const wstring& path) {
        if (player) {
            if (paused) player->Play(); else player->Pause();
            return;
        }
        WIN32_FILE_ATTRIBUTE_DATA attrs{};
        if (!localEntry(path, attrs) || (attrs.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)) { failed = true; return; }
        if (!library) library = LoadLibraryExW(L"mfplay.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
        auto create = library ? reinterpret_cast<decltype(&MFPCreateMediaPlayer)>(
            GetProcAddress(library, "MFPCreateMediaPlayer")) : nullptr;
        screen = CreateWindowExW(0, L"STATIC", L"", WS_CHILD | WS_VISIBLE | WS_DISABLED | SS_BLACKRECT,
              area.left, area.top, area.right - area.left, area.bottom - area.top,
              window, nullptr, GetModuleHandleW(nullptr), nullptr);
        auto* events = new PlaybackEvents(window, ++serial);
        failed = false;
        if (!create || !screen || FAILED(create(path.c_str(), TRUE, MFP_OPTION_NONE, events, screen, &player))) {
            stop();
            failed = true;
        }
        events->Release();
    }
    void event(WPARAM token, LPARAM type) {
        if (token != serial || !player) return;
        switch (type) {
            case MFP_EVENT_TYPE_PLAY: paused = false; break;
            case MFP_EVENT_TYPE_PAUSE: paused = true; break;
            case MFP_EVENT_TYPE_PLAYBACK_ENDED: stop(); break;
            case MFP_EVENT_TYPE_ERROR: stop(); failed = true; break;
        }
    }
    ~Video() {
        stop();
        if (library) FreeLibrary(library);
    }
};

struct Theme {
    COLORREF background, bar, ink, muted, accent, border, error;
};
Theme colors(int flags) {
    HIGHCONTRASTW contrast{sizeof(contrast)};
    if (SystemParametersInfoW(SPI_GETHIGHCONTRAST, sizeof(contrast), &contrast, 0) &&
        (contrast.dwFlags & HCF_HIGHCONTRASTON))
        return {GetSysColor(COLOR_WINDOW), GetSysColor(COLOR_BTNFACE), GetSysColor(COLOR_WINDOWTEXT),
                GetSysColor(COLOR_BTNTEXT), GetSysColor(COLOR_HOTLIGHT), GetSysColor(COLOR_WINDOWFRAME),
                GetSysColor(COLOR_WINDOWTEXT)};
    bool day = flags & light;
    if (flags & systemTheme) {
        DWORD value{}, size = sizeof(value);
        if (RegGetValueW(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize",
                         L"AppsUseLightTheme", RRF_RT_REG_DWORD, nullptr, &value, &size) == ERROR_SUCCESS)
            day = value != 0;
    }
    if (day) return {RGB(255,255,255), RGB(235,239,245), RGB(34,42,54), RGB(91,103,119),
                     RGB(0,105,190), RGB(199,209,221), RGB(177,43,54)};
    return {RGB(19,21,25), RGB(27,30,36), RGB(226,231,239), RGB(154,164,178),
            RGB(97,187,255), RGB(55,60,69), RGB(255,112,112)};
}
void fill(HDC dc, RECT rect, COLORREF color) {
    SetDCBrushColor(dc, color);
    FillRect(dc, &rect, static_cast<HBRUSH>(GetStockObject(DC_BRUSH)));
}
void text(HDC dc, RECT rect, const wstring& value, COLORREF color, UINT align = DT_LEFT) {
    SetTextColor(dc, color);
    DrawTextW(dc, value.c_str(), -1, &rect,
        DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | align);
}

// Match the back buffer to the actual window, never to zoomed dimensions.
// A drag only redraws the clipped source rectangle. Closing releases both DCs.
class BackBuffer {
    HDC dc{};
    HBITMAP image{};
    HGDIOBJ original{};
    int width{}, height{};
public:
    void reset() {
        if (dc && original) SelectObject(dc, original);
        if (image) DeleteObject(image);
        if (dc) DeleteDC(dc);
        dc = nullptr; image = nullptr; original = nullptr;
    }
    HDC ensure(HDC display, int w, int h) {
        if (dc && width == w && height == h) return dc;
        reset();
        if (w < 1 || h < 1) return nullptr;
        dc = CreateCompatibleDC(display);
        image = CreateCompatibleBitmap(display, w, h);
        if (!dc || !image || !(original = SelectObject(dc, image))) { reset(); return nullptr; }
        width = w; height = h;
        return dc;
    }
    ~BackBuffer() { reset(); }
};
struct Slice {
    int origin{}, size{}, first{}, count{};
};
Slice visibleSlice(int origin, int extent, int source, int start, int end) {
    // Include partially visible edge pixels and project their boundaries
    // back to the destination to keep panning smooth at extreme zoom.
    if (extent <= 0 || source <= 0 || origin >= end || origin + extent <= start) return {};
    auto scale = double(source) / extent;
    int first = std::max(0, int(std::floor((start - origin) * scale)));
    int last = std::min(source, int(std::ceil((end - origin) * scale)));
    int a = int(std::round(first / scale)), b = int(std::round(last / scale));
    return {origin + a, b - a, first, last - first};
}

#include "reader_view.h"

class Preview {
public:
    bool service{};
    int flags{};
    HWND window{}, owner{}, view{};
    HICON icon{};
    Theme theme{};
    UINT taskbarCreated{};
    HWINEVENTHOOK foreground{}, selection{};
    Pipeline pipeline;
    Video video;
    BackBuffer buffer;
    Image image, pending;
    ReaderView reader;
    Request animation;
    bool paused{}, due{}, office{};
    wstring path;
    int page{}, pages{1}, exposure{}, residual{};
    bool loading{}, full{}, pdf{}, movie{}, hdr{}, requesting{}, dragging{}, dragMoved{};
    bool draggingWindow{}, overClose{};
    double zoom{1}, offsetX{}, offsetY{};
    POINT last{};
    int px(int logical) const { return MulDiv(logical, GetDpiForWindow(window), 96); }
    RECT bounds() const { RECT rect{}; GetClientRect(window, &rect); return rect; }
    RECT canvas() const {
        RECT rect = bounds();
        rect.left += 1; rect.right -= 1;
        rect.top += px(39); rect.bottom -= px(33);
        return rect;
    }
    RECT closeBox() const { return {bounds().right - px(46), 1, bounds().right - 1, px(38)}; }
    void repaint() { InvalidateRect(window, nullptr, FALSE); }
    bool tray(DWORD op) {
        NOTIFYICONDATAW data{sizeof(data)};
        data.hWnd = window;
        data.uID = 1;
        data.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
        data.hIcon = icon;
        data.uCallbackMessage = trayEvent;
        wcscpy_s(data.szTip, L"Image I Lite · 空格快速预览");
        return Shell_NotifyIconW(op, &data) != FALSE;
    }
    void trayMenu() {
        HMENU menu = CreatePopupMenu();
        if (!menu) return;
        AppendMenuW(menu, MF_STRING | MF_DISABLED, 2, L"Image I Lite · 空格快速预览");
        AppendMenuW(menu, MF_SEPARATOR, 0, nullptr);
        AppendMenuW(menu, MF_STRING, 1, L"退出空格预览服务");
        POINT pt{};
        GetCursorPos(&pt);
        SetForegroundWindow(window);
        auto picked = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                                     pt.x, pt.y, 0, window, nullptr);
        DestroyMenu(menu);
        PostMessageW(window, picked == 1 ? stopEvent : WM_NULL, 0, 0);
    }
    void reset() {
        reader.resetPosition();
        zoom = 1.; offsetX = offsetY = 0;
        dragging = draggingWindow = dragMoved = overClose = false;
        if (GetCapture() == window) ReleaseCapture();
    }
    void stopAnimation() {
        KillTimer(window, frameTimer);
        pending.reset();
        animation = {};
        paused = due = false;
    }
    void armFrame() {
        due = false;
        SetTimer(window, frameTimer, image->delay, nullptr);
        pipeline.advance(animation);
    }
    void frameDue() {
        KillTimer(window, frameTimer);
        if (!animation.id || paused) return;
        due = true;
        if (!pending) return;
        image = std::move(pending);
        armFrame();
        repaint();
    }
    void toggleFrame() {
        paused = !paused;
        if (paused) KillTimer(window, frameTimer);
        else frameDue();
        repaint();
    }
    void hide() {
        stopAnimation();
        KillTimer(window, selectionTimer);
        KillTimer(window, raiseTimer);
        reader = {};
        previewActive = useExposure = false;
        if (foreground) UnhookWinEvent(foreground);
        if (selection) UnhookWinEvent(selection);
        foreground = selection = nullptr;
        owner = view = nullptr;
        activeOwner = nullptr;
        requesting = false;
        reset();
        pipeline.cancel();
        video.stop();
        image.reset();
        buffer.reset();
        path.clear();
        ShowWindow(window, SW_HIDE);
        if (!service) PostQuitMessage(0);
    }
    void locate() {
        MONITORINFO info{sizeof(info)};
        HMONITOR display = MonitorFromWindow(owner ? owner : GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        if (!GetMonitorInfoW(display, &info)) return;
        RECT r = info.rcWork;
        int w = r.right - r.left, h = r.bottom - r.top;
        SetWindowPos(window, nullptr, r.left + w / 8, r.top + h / 8,
                     w * 3 / 4, h * 3 / 4, SWP_NOZORDER | SWP_NOACTIVATE);
    }
    void reload(bool keep) {
        stopAnimation();
        if (!keep) { image.reset(); reader = {}; }
        loading = true;
        full = false;
        auto rect = canvas();
        int side = std::clamp<int>(std::max(rect.right - rect.left, rect.bottom - rect.top), 1024, maxSide);
        pipeline.load({0, path, side, page, exposure}, !keep && page == 0 && exposure == 0 && (flags & cached));
        repaint();
    }
    // Explorer keeps keyboard focus, even if its own window is pinned.
    // Reassert after shell activation settles, never from a repeating poll.
    void raise(bool opening = false) {
        if (!previewActive) return;
        SetWindowPos(window, HWND_TOPMOST, 0, 0, 0, 0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER |
            (opening ? SWP_SHOWWINDOW : 0) | (service || !opening ? SWP_NOACTIVATE : 0));
        if (opening) SetTimer(window, raiseTimer, 120, nullptr);
    }
    void show(wstring file) {
        requesting = false;
        if (file.empty()) { hide(); return; }
        if (path == file) { raise(); return; }
        // Switching while an earlier video is still starting must never
        // let its completion message control playback for this selection.
        video.stop();
        reset();
        path = std::move(file);
        page = exposure = residual = 0; pages = 1;
        const auto dot = path.rfind(L'.');
        const auto* ext = dot == wstring::npos ? L"" : path.c_str() + dot;
        office = isOffice(ext);
        pdf = office || !_wcsicmp(ext, L".pdf") || !_wcsicmp(ext, L".ai");
        movie = isMovie(ext);
        hdr = !_wcsicmp(ext, L".hdr") || !_wcsicmp(ext, L".exr");
        useExposure = hdr;
        if (!IsWindowVisible(window)) {
            locate();
            if (service) {
                foreground = SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, nullptr,
                            onEvent, 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
                if (flags & follow) {
                    DWORD pid{};
                    GetWindowThreadProcessId(owner, &pid);
                    selection = SetWinEventHook(EVENT_OBJECT_SELECTION, EVENT_OBJECT_SELECTIONWITHIN,
                            nullptr, onEvent, pid, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
                }
            }
        }
        const auto name = path.substr(path.find_last_of(L"/\\") + 1);
        SetWindowTextW(window, (name + L" · Image I Lite 快速预览").c_str());
        previewActive = true;
        reload(false);
        raise(true);
    }
    static void CALLBACK onEvent(HWINEVENTHOOK, DWORD event, HWND source, LONG, LONG, DWORD, DWORD) {
        HWND hwnd = target;
        if (!hwnd) return;
        auto* app = reinterpret_cast<Preview*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
        if (!app || !app->owner) return;
        if (event == EVENT_SYSTEM_FOREGROUND) {
            if (source != app->owner && source != hwnd && (app->flags & blur)) app->hide();
            else app->raise();
        } else if (source && (source == app->view || IsChild(app->view, source))) {
            SetTimer(hwnd, selectionTimer, 36, nullptr);
        }
    }
    void select(HWND frame) {
        HWND pane = focusedView(frame);
        if (!pane || frame != GetForegroundWindow()) return;
        requesting = true;
        pipeline.select(frame, pane);
    }
    void selected(const Selection& result) {
        if (!pipeline.current(result)) return;
        requesting = false;
        if (GetForegroundWindow() != result.owner || focusedView(result.owner) != result.view) {
            if (flags & blur) hide();
            return;
        }
        owner = result.owner; view = result.view;
        activeOwner = owner;
        show(result.path);
    }
    void loaded(Result& result) {
        if (!pipeline.current(result.request)) return;
        if (result.request.nextFrame) {
            if (!animation.id) return;
            if (!result.image) { stopAnimation(); repaint(); return; }
            pending = std::move(result.image);
            if (due && !paused) frameDue();
            return;
        }
        if (full) return;
        if (!result.request.cacheOnly) raise();
        if (result.content) {
            reader.data = std::move(result.content);
            image.reset();
            movie = office = pdf = hdr = loading = false;
            useExposure = false;
            full = true;
            repaint();
            return;
        }
        if (!result.request.cacheOnly) {
            loading = false;
            full = bool(result.image);
            if (full) pages = result.image->pages;
        }
        if (result.image) image = std::move(result.image);
        if (full && image->delay) {
            animation = result.request;
            armFrame();
        }
        repaint();
    }
    void key(DWORD vk, HWND frame) {
        if (vk == VK_SPACE) {
            if (service && frame != GetForegroundWindow()) return;
            if (service && previewActive && frame != owner) { hide(); select(frame); }
            else if (previewActive || requesting) hide();
            else if (service) select(frame);
            return;
        }
        if (!previewActive || (service && (frame != owner || frame != GetForegroundWindow() ||
            focusedView(frame) != view))) return;
        if (vk == VK_ESCAPE) hide();
        else if (vk == VK_RETURN && !requesting && (previewable(path) || reader.isFolder())) {
            // Keep the path alive across deactivation and potential WM_ACTIVATE.
            auto file = path;
            const bool directory = reader.isFolder();
            hide();
            SHELLEXECUTEINFOW open{sizeof(open)};
            open.fMask = SEE_MASK_NOASYNC;
            open.lpFile = file.c_str();
            if (directory) open.lpVerb = L"explore";
            open.nShow = SW_SHOWNORMAL;
            ShellExecuteExW(&open);
        } else if (arrow(vk) && (flags & follow) && owner) {
            SetTimer(window, selectionTimer, 38, nullptr);
        } else if (exposureKey(vk) && hdr) {
            int value = std::clamp(exposure + ((vk == VK_OEM_PLUS || vk == VK_ADD) ? 1 : -1), -8, 8);
            if (value != exposure) { exposure = value; reload(true); }
        }
    }
    void wheel(int delta, POINT point, bool control) {
        if (reader.data) {
            if (reader.wheel(delta, control)) repaint();
            return;
        }
        if (movie && video.player) return;
        if (pdf && !control) {
            residual -= delta;
            int increment = residual / WHEEL_DELTA;
            residual %= WHEEL_DELTA;
            int next = std::clamp(page + increment, 0, pages - 1);
            if (page != next) { page = next; reset(); reload(false); }
            return;
        }
        auto r = canvas();
        if (!image || !PtInRect(&r, point)) return;
        double scale = std::clamp(zoom * std::pow(1.16, delta / 120.), .1, 32.);
        double x = point.x - (r.left + r.right) / 2.;
        double y = point.y - (r.top + r.bottom) / 2.;
        offsetX = x - (x - offsetX) * scale / zoom;
        offsetY = y - (y - offsetY) * scale / zoom;
        zoom = scale;
        repaint();
    }
    void down(POINT point) {
        auto close = closeBox();
        if (PtInRect(&close, point)) { hide(); return; }
        auto area = canvas();
        if (!PtInRect(&area, point)) {
            if (movie && !loading && point.y >= area.bottom) {
                video.toggle(window, area, path);
                repaint();
                return;
            }
            draggingWindow = true;
            last = point;
            ClientToScreen(window, &last);
            SetCapture(window);
            return;
        }
        if (reader.data) {
            reader.down(point);
            if (reader.move(point)) repaint();
        }
        dragging = true;
        last = point;
        dragMoved = false;
        SetCapture(window);
    }
    void move(POINT point) {
        if (draggingWindow) {
            POINT screen = point;
            ClientToScreen(window, &screen);
            RECT rect{};
            GetWindowRect(window, &rect);
            SetWindowPos(window, nullptr, rect.left + screen.x - last.x, rect.top + screen.y - last.y,
                         0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            last = screen;
            return;
        }
        if (!dragging) {
            auto rect = closeBox();
            bool hover = PtInRect(&rect, point) != FALSE;
            if (hover != overClose) {
                overClose = hover;
                if (hover) {
                    TRACKMOUSEEVENT track{sizeof(track), TME_LEAVE, window, 0};
                    TrackMouseEvent(&track);
                }
                repaint();
            }
            return;
        }
        int dx = point.x - last.x, dy = point.y - last.y;
        if (!dx && !dy) return;
        last = point;
        dragMoved = true;
        if (reader.data) {
            if (reader.move(point)) repaint();
            return;
        }
        offsetX += dx; offsetY += dy;
        repaint();
    }
    void up() {
        if (draggingWindow) { draggingWindow = false; ReleaseCapture(); return; }
        if (!dragging) return;
        dragging = false;
        ReleaseCapture();
        if (!dragMoved && animation.id) toggleFrame();
        if (!dragMoved && movie && !loading) {
            video.toggle(window, canvas(), path);
            repaint();
        }
    }
    void drawPhoto(HDC dc, RECT area) {
        if (!image || video.player) return;
        int width = area.right - area.left, height = area.bottom - area.top;
        double scale = std::min(double(width) / image->width, double(height) / image->height) * zoom;
        int w = std::max(1, int(image->width * scale));
        int h = std::max(1, int(image->height * scale));
        int x = area.left + (width - w) / 2 + int(offsetX);
        int y = area.top + (height - h) / 2 + int(offsetY);
        auto sx = visibleSlice(x, w, image->width, area.left, area.right);
        auto sy = visibleSlice(y, h, image->height, area.top, area.bottom);
        if (!sx.count || !sy.count) return;
        auto source = CreateCompatibleDC(dc);
        if (!source) return;
        auto old = SelectObject(source, image->handle);
        int saved = SaveDC(dc);
        IntersectClipRect(dc, area.left, area.top, area.right, area.bottom);
        AlphaBlend(dc, sx.origin, sy.origin, sx.size, sy.size, source,
                   sx.first, sy.first, sx.count, sy.count, BLENDFUNCTION{AC_SRC_OVER, 0, 255, AC_SRC_ALPHA});
        RestoreDC(dc, saved);
        SelectObject(source, old);
        DeleteDC(source);
    }
    void draw(HDC dc) {
        RECT all = bounds(), area = canvas();
        fill(dc, all, theme.border);
        RECT top{1,1,all.right - 1,area.top}, bottom{1,area.bottom,all.right - 1,all.bottom - 1};
        fill(dc, top, theme.bar);
        fill(dc, bottom, theme.bar);
        fill(dc, area, theme.background);
        SetBkMode(dc, TRANSPARENT);
        HFONT font = CreateFontW(-px(14),0,0,0,FW_NORMAL,FALSE,FALSE,FALSE,DEFAULT_CHARSET,0,0,
                                 CLEARTYPE_QUALITY,0,L"Microsoft YaHei UI");
        auto old = SelectObject(dc, font);
        DrawIconEx(dc, px(12), px(9), icon, px(20), px(20), 0, nullptr, DI_NORMAL);
        top.left = px(42);
        top.right = closeBox().left;
        if (overClose) {
            auto hint = top;
            hint.left = hint.right - px(98);
            top.right = hint.left;
            fill(dc, hint, theme.bar);
            text(dc, hint, L"关闭窗口  Esc", theme.muted, DT_CENTER);
        }
        text(dc, top, path.substr(path.find_last_of(L"/\\") + 1), theme.ink);
        text(dc, closeBox(), L"×", overClose ? theme.error : theme.ink, DT_CENTER);
        if (reader.data) reader.draw(dc, area, theme, GetDpiForWindow(window));
        else if (image) drawPhoto(dc, area);
        else if (!video.player) text(dc, area, loading ? L"正在加载预览…" :
                (movie ? L"未取得视频封面，点击画面尝试播放" :
                 office ? L"无法读取文档内容，请检查文件是否加密或损坏" :
                 L"未找到可用预览，按 Enter 用默认应用打开"),
                theme.muted, DT_CENTER);
        bottom.left += px(14);
        bottom.right -= px(14);
        auto help = bottom;
        wstring message;
        if (reader.data) message = reader.status();
        else if (animation.id) message = paused ? L"已暂停    点击继续播放" : L"动图播放中    点击暂停";
        else if (pdf) message = wstring(office ? L"内容预览    第 " : L"第 ") + std::to_wstring(page + 1) + L" / " + std::to_wstring(pages) +
                           L" 页    滚轮翻页    Ctrl + 滚轮缩放";
        else if (movie) message = video.failed ? L"Windows 无法播放此视频，按 Enter 用默认应用打开" :
                            (video.player && !video.paused ? L"点击暂停" : L"点击播放");
        else if (hdr) message = L"曝光 " + std::to_wstring(exposure) + L" EV    + / − 调节曝光";
        else message = L"滚轮缩放    拖动平移    双击复位";
        if (!movie && image) message = std::to_wstring(int(zoom * 100 + .5)) + L"%    " + message;
        if (image && !full && !video.player) message += loading ? L"    加载中…" : L"    缩略图";
        if (all.right > px(720)) {
            help.left = bottom.right - px(264);
            bottom.right = help.left - px(12);
            text(dc, help, L"Enter 打开    空格 / Esc 关闭", theme.muted, DT_RIGHT);
        }
        text(dc, bottom, message, video.failed ? theme.error : theme.accent);
        SelectObject(dc, old);
        DeleteObject(font);
    }
    void paint() {
        PAINTSTRUCT ps{};
        auto dc = BeginPaint(window, &ps);
        RECT r = bounds();
        if (auto mem = buffer.ensure(dc, r.right, r.bottom)) {
            draw(mem);
            BitBlt(dc,0,0,r.right,r.bottom,mem,0,0,SRCCOPY);
        } else draw(dc);
        EndPaint(window, &ps);
    }
};

LRESULT CALLBACK procedure(HWND hwnd, UINT msg, WPARAM w, LPARAM l) {
    auto* app = reinterpret_cast<Preview*>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
    if (!app) return DefWindowProcW(hwnd, msg, w, l);
    if (app->service && msg == app->taskbarCreated) { app->tray(NIM_ADD); return 0; }
    switch (msg) {
        case keyEvent:
            app->key(static_cast<DWORD>(w), reinterpret_cast<HWND>(l)); return 0;
        case WM_KEYDOWN:
            if (!app->service && !(l & (1u << 30)) && bareKey()) app->key(static_cast<DWORD>(w), nullptr);
            return 0;
        case WM_TIMER:
            if (w == raiseTimer) { KillTimer(hwnd, raiseTimer); app->raise(); }
            if (w == frameTimer) app->frameDue();
            if (w == selectionTimer) {
                KillTimer(hwnd, selectionTimer);
                if (app->owner && previewActive) app->select(app->owner);
            }
            return 0;
        case selectionReady: {
            auto result = app->pipeline.takeSelection();
            if (result) app->selected(*result);
            return 0;
        }
        case imageReady: {
            auto result = app->pipeline.takeResult(w != 0);
            if (result) app->loaded(*result);
            return 0;
        }
        case videoEvent: app->video.event(w, l); app->repaint(); return 0;
        case trayEvent:
            if (l == WM_RBUTTONUP || l == WM_LBUTTONUP || l == WM_CONTEXTMENU) app->trayMenu();
            return 0;
        case WM_MOUSEACTIVATE: if (app->service) return MA_NOACTIVATE; break;
        case WM_MOUSEWHEEL: {
            POINT pt{GET_X_LPARAM(l), GET_Y_LPARAM(l)};
            ScreenToClient(hwnd, &pt);
            app->wheel(GET_WHEEL_DELTA_WPARAM(w), pt, w & MK_CONTROL);
            return 0;
        }
        case WM_LBUTTONDOWN: app->down({GET_X_LPARAM(l), GET_Y_LPARAM(l)}); return 0;
        case WM_MOUSEMOVE: app->move({GET_X_LPARAM(l), GET_Y_LPARAM(l)}); return 0;
        case WM_LBUTTONUP: app->up(); return 0;
        case WM_LBUTTONDBLCLK: app->reset(); app->repaint(); return 0;
        case WM_CAPTURECHANGED: app->draggingWindow = app->dragging = false; return 0;
        case WM_MOUSELEAVE:
            if (app->overClose) { app->overClose = false; app->repaint(); }
            return 0;
        case WM_SETTINGCHANGE: case WM_THEMECHANGED:
            app->theme = colors(app->flags); app->repaint(); return 0;
        case WM_DPICHANGED: {
            auto* r = reinterpret_cast<RECT*>(l);
            SetWindowPos(hwnd, nullptr, r->left, r->top, r->right - r->left, r->bottom - r->top,
                         SWP_NOZORDER | SWP_NOACTIVATE);
            return 0;
        }
        case WM_SIZE:
            if (app->video.screen && app->video.player) {
                auto r = app->canvas();
                MoveWindow(app->video.screen, r.left, r.top, r.right - r.left, r.bottom - r.top, TRUE);
                app->video.player->UpdateVideo();
            }
            app->repaint();
            return 0;
        case WM_ERASEBKGND: return 1;
        case WM_PAINT: app->paint(); return 0;
        case WM_ACTIVATE:
            if (!app->service && LOWORD(w) == WA_INACTIVE && (app->flags & blur) && previewActive)
                app->hide();
            break;
        case WM_CLOSE: app->hide(); return 0;
        case WM_ENDSESSION: if (!w) break; [[fallthrough]];
        case stopEvent: PostQuitMessage(0); return 0;
    }
    return DefWindowProcW(hwnd, msg, w, l);
}

int run(PCWSTR initial, int flags) {
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    Apartment apartment;
    Preview app;
    app.flags = flags;
    app.service = !initial;
    app.theme = colors(flags);
    auto instance = GetModuleHandleW(nullptr);
    WNDCLASSEXW cls{sizeof(cls)};
    cls.style = CS_DBLCLKS;
    cls.hInstance = instance;
    cls.lpszClassName = app.service ? listenerClass : popupClass;
    cls.lpfnWndProc = procedure;
    cls.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    cls.hIcon = app.icon = LoadIconW(instance, MAKEINTRESOURCEW(1));
    if (!RegisterClassExW(&cls)) return 1;
    DWORD style = app.service ? WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE : WS_EX_APPWINDOW;
    auto hwnd = app.window = CreateWindowExW(style | WS_EX_TOPMOST, cls.lpszClassName, L"Image I Lite 快速预览",
         WS_POPUP | WS_CLIPCHILDREN, 0, 0, 0, 0, nullptr, nullptr, instance, nullptr);
    if (!hwnd) return 2;
    app.pipeline.bind(hwnd);
    app.taskbarCreated = RegisterWindowMessageW(L"TaskbarCreated");
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(&app));
    int status{};
    {
        KeyboardPump hook;
        if (app.service) {
            target = hwnd;
            if (!hook.start()) status = 3;
            else if (!app.tray(NIM_ADD) || !SetPropW(hwnd, readyProperty, reinterpret_cast<HANDLE>(1))) status = 4;
        } else app.show(initial);
        if (!status) {
            MSG msg{};
            while (GetMessageW(&msg, nullptr, 0, 0) > 0) {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        app.hide();
        if (app.service) {
            RemovePropW(hwnd, readyProperty);
            app.tray(NIM_DELETE);
        }
    }
    target = nullptr;
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
    DestroyWindow(hwnd);
    UnregisterClassW(cls.lpszClassName, instance);
    return status;
}
} // namespace

extern "C" int quick_archive_list(uintptr_t section) {
    using namespace quick_archive;
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    try {
        worker::View view(reinterpret_cast<HANDLE>(section));
        auto p = view.p;
        if (!p || p->version != worker::version || p->path[32767]) return 1;
        const wstring file = p->path;
        WIN32_FILE_ATTRIBUTE_DATA attrs{};
        if (!supports(file) || !localEntry(file, attrs) || (attrs.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY))
            return 2;
        std::atomic<unsigned> generation{1};
        auto result = quick_archive::list(file, generation, 1);
        if (result.items.size() > quick_archive::detail::maxItems || result.note.size() >= 128) return 3;
        wcscpy_s(p->note, result.note.c_str());
        p->count = DWORD(result.items.size());
        for (DWORD i = 0; i < p->count; ++i) {
            const auto& item = result.items[i];
            if (item.name.size() >= 514) return 4;
            wcscpy_s(p->entries[i].name, item.name.c_str());
            p->entries[i].size = item.size;
            p->entries[i].folder = item.folder;
        }
        return 0;
    } catch (...) { return 5; }
}

extern "C" int quick_running() {
    HWND window = FindWindowW(listenerClass, nullptr);
    return window && GetPropW(window, readyProperty) != nullptr;
}
extern "C" void quick_stop() {
    HWND window = FindWindowW(listenerClass, nullptr);
    if (!window) return;
    DWORD pid{};
    GetWindowThreadProcessId(window, &pid);
    HANDLE service = OpenProcess(SYNCHRONIZE, FALSE, pid);
    PostMessageW(window, stopEvent, 0, 0);
    if (service) {
        WaitForSingleObject(service, 1500);
        CloseHandle(service);
    }
}
extern "C" int quick_run(const wchar_t* initialPathOrNull, int flags) {
    HANDLE guard{};
    if (!initialPathOrNull) {
        guard = CreateMutexW(nullptr, FALSE, L"Local\\Redyans.ImageILite.QuickPreview.v1");
        if (!guard) return 5;
        if (GetLastError() == ERROR_ALREADY_EXISTS) { CloseHandle(guard); return 0; }
    }
    int status{};
    try { status = run(initialPathOrNull, flags); }
    catch (...) { status = 6; }
    if (guard) CloseHandle(guard);
    return status;
}
