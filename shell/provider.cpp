// File-based shell bridge. Never parse an asset or load its codecs inside Explorer.
// Reuse at most two isolated workers for bursts of requests, with an idle timeout.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <shobjidl_core.h>
#include <thumbcache.h>
#include <strsafe.h>
#include <new>
#include "channel.h"

static constexpr GUID classId = {0xd41b48d2,0xa0f9,0x4c32,{0x82,0x04,0xcb,0x8c,0x34,0x5e,0x32,0xfa}};
static constexpr wchar_t serverKey[] =
    L"Software\\Classes\\CLSID\\{D41B48D2-A0F9-4C32-8204-CB8C345E32FA}\\InprocServer32";
static volatile LONG locks;
static constexpr UINT maxSize = 512;
struct Slot {
    bool busy{};
    DecodeChannel channel;
};
static Slot slots[2];
// Short bursts from several Explorer threads should queue for one of the
// two workers. Do not lose the third thumbnail merely because both are busy.
static SRWLOCK poolLock = SRWLOCK_INIT;
static CONDITION_VARIABLE available = CONDITION_VARIABLE_INIT;
struct Lease {
    Slot* slot{};
    Lease() {
        const auto until = GetTickCount64() + 1800;
        AcquireSRWLockExclusive(&poolLock);
        for (;;) {
            for (auto& s : slots) {
                if (!s.busy) { s.busy = true; slot = &s; break; }
            }
            const auto now = GetTickCount64();
            if (slot || now >= until ||
                !SleepConditionVariableSRW(&available, &poolLock, DWORD(until - now), 0)) break;
        }
        ReleaseSRWLockExclusive(&poolLock);
    }
    ~Lease() {
        if (!slot) return;
        AcquireSRWLockExclusive(&poolLock);
        slot->busy = false;
        ReleaseSRWLockExclusive(&poolLock);
        WakeConditionVariable(&available);
    }
};
struct Buffer {
    void* ptr;
    explicit Buffer(size_t bytes) : ptr(CoTaskMemAlloc(bytes)) {}
    ~Buffer() { CoTaskMemFree(ptr); }
};
static bool localFile(PCWSTR path) {
    if (!path || !*path || wcschr(path, L'"')) return false;
    if (wcsncmp(path,L"\\\\?\\",4)==0) path += 4;
    if (!((*path>=L'A' && *path<=L'Z') || (*path>=L'a' && *path<=L'z')) ||
        path[1]!=L':' || path[2]!=L'\\' || !path[3] || wcschr(path+3,L':')) return false;
    WCHAR drive[] = { *path, L':', L'\\', 0 };
    const UINT type = GetDriveTypeW(drive);
    return type==DRIVE_FIXED || type==DRIVE_REMOVABLE || type==DRIVE_RAMDISK;
}

static HRESULT render(PCWSTR path, UINT edge, HBITMAP* result, WTS_ALPHATYPE* alpha) {
    if (!localFile(path)) return E_FAIL;
    const DWORD flags = GetFileAttributesW(path);
    if (flags == INVALID_FILE_ATTRIBUTES || flags & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT |
        FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_RECALL_ON_OPEN)) return E_FAIL;
    Lease lease;
    if (!lease.slot) return HRESULT_FROM_WIN32(ERROR_BUSY);
    Buffer paths(32768 * sizeof(WCHAR)), output(4ull*edge*edge);
    if (!paths.ptr || !output.ptr) return E_OUTOFMEMORY;
    auto exe=static_cast<PWSTR>(paths.ptr);
    DWORD size=32768*sizeof(WCHAR);
    int w{},h{},pages{};
    if (RegGetValueW(HKEY_CURRENT_USER,serverKey,L"Viewer",RRF_RT_REG_SZ,nullptr,exe,&size)!=ERROR_SUCCESS ||
        !localFile(exe) || !lease.slot->channel.decode(exe,path,maxSize,edge,0,0,
            static_cast<BYTE*>(output.ptr),&w,&h,&pages)) return E_FAIL;
    BITMAPINFO info{};
    auto& bmi = info.bmiHeader;
    bmi.biSize = sizeof(bmi);
    bmi.biWidth = w;
    bmi.biHeight = -h;
    bmi.biPlanes = 1;
    bmi.biBitCount = 32;
    void* pixels = nullptr;
    HBITMAP bitmap = CreateDIBSection(nullptr,&info,DIB_RGB_COLORS,&pixels,nullptr,0);
    if (!bitmap) return E_OUTOFMEMORY;
    const DWORD needed = 4*w*h;
    auto src = static_cast<const BYTE*>(output.ptr);
    auto p = static_cast<BYTE*>(pixels);
    for (DWORD i=0; i<needed; i+=4) {
        const UINT a = src[i+3];
        p[i] = static_cast<BYTE>((src[i+2]*a+127)/255);
        p[i+1] = static_cast<BYTE>((src[i+1]*a+127)/255);
        p[i+2] = static_cast<BYTE>((src[i]*a+127)/255);
        p[i+3] = static_cast<BYTE>(a);
    }
    *result = bitmap;
    *alpha = WTSAT_ARGB;
    return S_OK;
}

template <class T> struct Ref {
    volatile LONG refs{1};
    Ref() { InterlockedIncrement(&locks); }
    ~Ref() { InterlockedDecrement(&locks); }
    ULONG add() { return InterlockedIncrement(&refs); }
    ULONG drop() {
        ULONG remaining = InterlockedDecrement(&refs);
        if (!remaining) delete static_cast<T*>(this);
        return remaining;
    }
};
class Provider final : public Ref<Provider>, public IThumbnailProvider, public IInitializeWithFile, public IInitializeWithItem {
    PWSTR path{};
public:
    ~Provider() { CoTaskMemFree(path); }
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid,void** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (iid==IID_IUnknown || iid==__uuidof(IThumbnailProvider)) *out = static_cast<IThumbnailProvider*>(this);
        else if (iid==__uuidof(IInitializeWithFile)) *out = static_cast<IInitializeWithFile*>(this);
        else if (iid==__uuidof(IInitializeWithItem)) *out = static_cast<IInitializeWithItem*>(this);
        else return E_NOINTERFACE;
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return add(); }
    ULONG STDMETHODCALLTYPE Release() override { return drop(); }
    HRESULT STDMETHODCALLTYPE Initialize(PCWSTR file,DWORD) override {
        if (path) return HRESULT_FROM_WIN32(ERROR_ALREADY_INITIALIZED);
        if (!file) return E_INVALIDARG;
        size_t length = wcsnlen(file,32768);
        if (!length || length>=32768) return E_INVALIDARG;
        path = static_cast<PWSTR>(CoTaskMemAlloc((length+1)*sizeof(WCHAR)));
        if (!path) return E_OUTOFMEMORY;
        memcpy(path,file,(length+1)*sizeof(WCHAR));
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE Initialize(IShellItem* item,DWORD) override {
        if (path) return HRESULT_FROM_WIN32(ERROR_ALREADY_INITIALIZED);
        return item ? item->GetDisplayName(SIGDN_FILESYSPATH,&path) : E_INVALIDARG;
    }
    HRESULT STDMETHODCALLTYPE GetThumbnail(UINT requested,HBITMAP* result,WTS_ALPHATYPE* alpha) override {
        if (!result || !alpha) return E_POINTER;
        *result = nullptr;
        *alpha = WTSAT_UNKNOWN;
        if (!path || !requested) return E_INVALIDARG;
        return render(path, requested>maxSize ? maxSize : requested, result, alpha);
    }
};
class Factory final : public Ref<Factory>, public IClassFactory {
public:
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid,void** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (iid!=IID_IUnknown && iid!=IID_IClassFactory) return E_NOINTERFACE;
        *out = static_cast<IClassFactory*>(this);
        AddRef();
        return S_OK;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return add(); }
    ULONG STDMETHODCALLTYPE Release() override { return drop(); }
    HRESULT STDMETHODCALLTYPE CreateInstance(IUnknown* outer,REFIID iid,void** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (outer) return CLASS_E_NOAGGREGATION;
        auto obj = new(std::nothrow) Provider;
        if (!obj) return E_OUTOFMEMORY;
        HRESULT hr = obj->QueryInterface(iid,out);
        obj->Release();
        return hr;
    }
    HRESULT STDMETHODCALLTYPE LockServer(BOOL lock) override {
        if (lock) InterlockedIncrement(&locks);
        else InterlockedDecrement(&locks);
        return S_OK;
    }
};
STDAPI DllGetClassObject(REFCLSID cls, REFIID iid, void** out) {
    if (!out) return E_POINTER;
    *out = nullptr;
    if (cls!=classId) return CLASS_E_CLASSNOTAVAILABLE;
    auto factory = new(std::nothrow) Factory;
    if (!factory) return E_OUTOFMEMORY;
    HRESULT hr = factory->QueryInterface(iid,out);
    factory->Release();
    return hr;
}
STDAPI DllCanUnloadNow() {
    return InterlockedCompareExchange(&locks,0,0)==0 ? S_OK : S_FALSE;
}
