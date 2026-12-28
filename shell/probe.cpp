// Standalone integration test. Only built under target/debug, never packaged.
// Arguments: <dll> <local sample> [viewer exe]. With no viewer the probe itself
// supplies a full 512px RGBA frame to exercise channel reuse and alpha conversion.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <shobjidl_core.h>
#include <thumbcache.h>
#include <cstdio>
#include <cwchar>
#include "channel.h"

static constexpr GUID classId = {0xd41b48d2,0xa0f9,0x4c32,{0x82,0x04,0xcb,0x8c,0x34,0x5e,0x32,0xfa}};
static constexpr wchar_t serverKey[] =
    L"Software\\Classes\\CLSID\\{D41B48D2-A0F9-4C32-8204-CB8C345E32FA}\\InprocServer32";
#define CHECK(x) do { if (!(x)) { fwprintf(stderr,L"Probe failed at line %d, last error %lu\n",__LINE__,GetLastError()); return __LINE__; } } while(0)
struct Isolation {
    wchar_t path[256]{};
    HKEY root{};
    ~Isolation() {
        if (root) {
            RegOverridePredefKey(HKEY_CURRENT_USER,nullptr);
            RegCloseKey(root);
            RegDeleteTreeW(HKEY_CURRENT_USER,path);
        }
    }
};
extern "C" int imagei_decode_frame(const wchar_t* file,int edge,int page,int ev,
                                  unsigned char* pixels,int* w,int* h,int* pages) {
    if (GetFileAttributesW(file)==INVALID_FILE_ATTRIBUTES || page || ev) return 0;
    *w=*h=edge;
    *pages=1;
    auto rgba=reinterpret_cast<DWORD*>(pixels);
    for (int i=0;i<edge*edge;++i) rgba[i]=0x800102FF;
    // The test can detect that the same process was used for every request.
    rgba[1]=0xFF000000 | (GetCurrentProcessId() & 0xFFFFFF);
    return 1;
}
int wmain(int argc, wchar_t** argv) {
    if (argc==6 && !wcscmp(argv[1],L"--thumb-channel")) {
        return channel_main(_wcstoui64(argv[2],nullptr,10),_wcstoui64(argv[3],nullptr,10),
                            _wcstoui64(argv[4],nullptr,10),_wtoi(argv[5]));
    }
    CHECK(argc==3 || argc==4);
    Isolation test;
    swprintf_s(test.path,L"Software\\ImageILite\\Tests\\Probe-%lu",GetCurrentProcessId());
    CHECK(!RegCreateKeyExW(HKEY_CURRENT_USER,test.path,0,nullptr,0,KEY_ALL_ACCESS,nullptr,&test.root,nullptr));
    CHECK(!RegOverridePredefKey(HKEY_CURRENT_USER,test.root));
    wchar_t self[32768];
    CHECK(GetModuleFileNameW(nullptr,self,32768));
    PCWSTR exe = argc==4 ? argv[3] : self;
    CHECK(!RegSetKeyValueW(HKEY_CURRENT_USER,serverKey,L"Viewer",REG_SZ,exe,static_cast<DWORD>((wcslen(exe)+1)*sizeof(WCHAR))));
    HMODULE dll = LoadLibraryW(argv[1]);
    CHECK(dll);
    auto factoryFn = reinterpret_cast<HRESULT (WINAPI*)(REFCLSID,REFIID,void**)>(GetProcAddress(dll,"DllGetClassObject"));
    auto unload = reinterpret_cast<HRESULT (WINAPI*)()>(GetProcAddress(dll,"DllCanUnloadNow"));
    CHECK(factoryFn && unload && unload()==S_OK);
    IClassFactory* factory{};
    CHECK(SUCCEEDED(factoryFn(classId,IID_PPV_ARGS(&factory))));
    CHECK(unload()==S_FALSE);
    IInitializeWithFile* file{};
    CHECK(SUCCEEDED(factory->CreateInstance(nullptr,IID_PPV_ARGS(&file))));
    factory->Release();
    CHECK(SUCCEEDED(file->Initialize(argv[2],STGM_READ)));
    CHECK(FAILED(file->Initialize(argv[2],STGM_READ)));
    IThumbnailProvider* thumb{};
    CHECK(SUCCEEDED(file->QueryInterface(IID_PPV_ARGS(&thumb))));
    file->Release();
    HBITMAP image{};
    WTS_ALPHATYPE kind{};
    CHECK(FAILED(thumb->GetThumbnail(0,&image,&kind)));
    LARGE_INTEGER freq{};
    QueryPerformanceFrequency(&freq);
    DWORD first{};
    for (int i=0;i<5;++i) {
        LARGE_INTEGER start{},end{};
        QueryPerformanceCounter(&start);
        CHECK(SUCCEEDED(thumb->GetThumbnail(512,&image,&kind)) && image && kind==WTSAT_ARGB);
        QueryPerformanceCounter(&end);
        BITMAP bmp{};
        CHECK(GetObjectW(image,sizeof(bmp),&bmp) && bmp.bmBits && bmp.bmBitsPixel==32);
        CHECK(bmp.bmWidth>0 && bmp.bmWidth<=512 && bmp.bmHeight>0 && bmp.bmHeight<=512);
        if (argc==3) {
            CHECK(bmp.bmWidth==512 && bmp.bmHeight==512);
            auto words=static_cast<DWORD*>(bmp.bmBits);
            CHECK(words[0]==0x80800101);
            if (!i) first=words[1];
            CHECK(first==words[1]);
        }
        printf("Explorer provider #%d: %ld x %ld, %.2f ms\n",i+1,bmp.bmWidth,bmp.bmHeight,
               (end.QuadPart-start.QuadPart)*1000.0/freq.QuadPart);
        DeleteObject(image);
    }
    thumb->Release();
    CHECK(unload()==S_OK);
    FreeLibrary(dll);
    return 0;
}
