#pragma once
// Private, single-producer channel. No global IPC name or socket. The child
// inherits only a pagefile-backed section and two auto-reset events. Each
// DecodeChannel is owned by a single consumer (worker thread or pool lease).
#include <windows.h>
#include <strsafe.h>
#include <stdint.h>

extern "C" int imagei_decode_frame(const wchar_t* path, int edge, int page, int ev,
                                   unsigned char* rgba, int* width, int* height, int* pages);

namespace imagei_channel_detail {
struct Packet {
    DWORD version;
    int edge, page, ev;
    int succeeded, width, height, pages;
    WCHAR path[32768];
    BYTE* pixels() { return reinterpret_cast<BYTE*>(this+1); }
};
constexpr DWORD version = 0x49495001;
constexpr DWORD idleTime(int limit) { return limit == 512 ? 12000 : 20000; }
constexpr bool validLimit(unsigned limit) { return limit == 512 || limit == 2560; }
constexpr SIZE_T capacity(int limit) { return sizeof(Packet) + 4ull*limit*limit; }
struct Handle {
    HANDLE value{};
    Handle() = default;
    Handle(const Handle&) = delete;
    Handle& operator=(const Handle&) = delete;
    void close() {
        if (value) CloseHandle(value);
        value = nullptr;
    }
    ~Handle() { close(); }
};
struct Mapping {
    Packet* ptr;
    Mapping(HANDLE section, int limit) :
        ptr(static_cast<Packet*>(MapViewOfFile(section,FILE_MAP_READ|FILE_MAP_WRITE,0,0,capacity(limit)))) {}
    ~Mapping() { if (ptr) UnmapViewOfFile(ptr); }
};
struct HeapBuffer {
    void* ptr;
    explicit HeapBuffer(SIZE_T bytes) : ptr(HeapAlloc(GetProcessHeap(),0,bytes)) {}
    ~HeapBuffer() { if (ptr) HeapFree(GetProcessHeap(),0,ptr); }
};
struct StartupAttributes {
    LPPROC_THREAD_ATTRIBUTE_LIST ptr{};
    ~StartupAttributes() { if (ptr) DeleteProcThreadAttributeList(ptr); }
};
}

// Wait without polling. A decoder error returns an empty result but keeps
// the channel usable. A crash or timeout causes the parent to discard it.
inline int channel_main(uintptr_t map, uintptr_t request, uintptr_t done, unsigned maxEdge) {
    using namespace imagei_channel_detail;
    if (!map || !request || !done || !validLimit(maxEdge)) return 1;
    auto section = reinterpret_cast<HANDLE>(map);
    auto ready = reinterpret_cast<HANDLE>(request);
    auto complete = reinterpret_cast<HANDLE>(done);
    Mapping view(section, int(maxEdge));
    Packet* p = view.ptr;
    if (!p) return 2;
    for (;;) {
        const auto status = WaitForSingleObject(ready,idleTime(int(maxEdge)));
        if (status==WAIT_TIMEOUT) return 0;
        if (status!=WAIT_OBJECT_0 || p->version!=version || p->edge<1 || p->edge>int(maxEdge) ||
            !p->path[0] || p->path[32767]!=0 || p->page<0 || p->ev < -12 || p->ev > 12)
            return 3;
        p->width = p->height = p->pages = 0;
        p->succeeded = imagei_decode_frame(p->path,p->edge,p->page,p->ev,p->pixels(),
                                           &p->width,&p->height,&p->pages);
        if (!SetEvent(complete)) return 4;
    }
}

class DecodeChannel {
    imagei_channel_detail::Handle job, process, request, done;
    // Keep only the child's numeric section handle between requests. Thus
    // both worker memory and shared pixel storage disappear on idle exit.
    HANDLE remoteSection{};
    ULONGLONG last{};
    int capacityEdge{};
    WCHAR executable[32768]{};

    bool launch(PCWSTR exe, int limit) {
        using namespace imagei_channel_detail;
        job.value = CreateJobObjectW(nullptr,nullptr);
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE |
            JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        limits.ProcessMemoryLimit = (limit==512 ? 384ull : 512ull) << 20;
        if (!job.value || !SetInformationJobObject(job.value,JobObjectExtendedLimitInformation,&limits,sizeof(limits)))
            return false;

        Handle section;
        section.value = CreateFileMappingW(INVALID_HANDLE_VALUE,nullptr,PAGE_READWRITE,0,DWORD(capacity(limit)),nullptr);
        request.value = CreateEventW(nullptr,FALSE,FALSE,nullptr);
        done.value = CreateEventW(nullptr,FALSE,FALSE,nullptr);
        if (!section.value || !request.value || !done.value) return false;
        SIZE_T bytes{};
        InitializeProcThreadAttributeList(nullptr,1,0,&bytes);
        HeapBuffer storage(bytes), command(32768*sizeof(WCHAR));
        StartupAttributes attrs;
        auto list = static_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(storage.ptr);
        if (!list || !command.ptr || !InitializeProcThreadAttributeList(list,1,0,&bytes)) return false;
        attrs.ptr = list;
        const HANDLE inherit[]={section.value,request.value,done.value};
        auto line=static_cast<PWSTR>(command.ptr);
        if (FAILED(StringCchPrintfW(line,32768,L"\"%s\" --thumb-channel %llu %llu %llu %d",exe,
                (unsigned long long)(uintptr_t)section.value,(unsigned long long)(uintptr_t)request.value,
                (unsigned long long)(uintptr_t)done.value,limit))) return false;
        STARTUPINFOEXW si{};
        si.StartupInfo.cb=sizeof(si);
        si.lpAttributeList=attrs.ptr;
        PROCESS_INFORMATION pi{};
        for (auto h:inherit) if (!SetHandleInformation(h,HANDLE_FLAG_INHERIT,HANDLE_FLAG_INHERIT)) return false;
        if (!UpdateProcThreadAttribute(list,0,PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
                const_cast<HANDLE*>(inherit),sizeof(inherit),nullptr,nullptr)) return false;
        const DWORD flags=EXTENDED_STARTUPINFO_PRESENT|CREATE_SUSPENDED|CREATE_NO_WINDOW|
            (limit==512 ? BELOW_NORMAL_PRIORITY_CLASS : NORMAL_PRIORITY_CLASS);
        if (!CreateProcessW(exe,line,nullptr,nullptr,TRUE,flags,nullptr,nullptr,&si.StartupInfo,&pi)) return false;
        process.value = pi.hProcess;
        Handle thread;
        thread.value = pi.hThread;
        remoteSection = section.value;
        section.close();
        SetHandleInformation(request.value,HANDLE_FLAG_INHERIT,0);
        SetHandleInformation(done.value,HANDLE_FLAG_INHERIT,0);
        if (!AssignProcessToJobObject(job.value,process.value)) {
            TerminateProcess(process.value,1);
            return false;
        }
        if (FAILED(StringCchCopyW(executable,32768,exe)) || ResumeThread(thread.value)==DWORD(-1)) return false;
        capacityEdge = limit;
        return true;
    }
public:
    DecodeChannel() = default;
    DecodeChannel(const DecodeChannel&) = delete;
    DecodeChannel& operator=(const DecodeChannel&) = delete;
    ~DecodeChannel() { reset(); }
    void reset() {
        job.close();
        process.close();
        request.close();
        done.close();
        last = 0;
        remoteSection = nullptr;
        executable[0] = 0;
    }
    bool decode(const wchar_t* exe,const wchar_t* path,int maxEdge,int edge,int page,int ev,
                unsigned char* rgba,int* width,int* height,int* pages,HANDLE cancel=nullptr) {
        using namespace imagei_channel_detail;
        if (!exe || !*exe || !path || !*path || !validLimit(maxEdge) || edge<1 || edge>maxEdge ||
            page<0 || ev < -12 || ev > 12 || !rgba || !width || !height || !pages ||
            wcsnlen(path,32768)>=32768 || wcschr(exe,L'"')) return false;
        if (cancel && WaitForSingleObject(cancel,0)!=WAIT_TIMEOUT) return false;
        // Restart before reaching the idle boundary to avoid racing a child
        // that is already going through process teardown.
        if (process.value && (capacityEdge!=maxEdge || wcscmp(executable,exe) ||
                GetTickCount64()-last >= idleTime(maxEdge)-500 ||
                WaitForSingleObject(process.value,0)!=WAIT_TIMEOUT)) reset();
        if (!process.value && !launch(exe,maxEdge)) { reset(); return false; }
        Handle section;
        if (!DuplicateHandle(process.value,remoteSection,GetCurrentProcess(),&section.value,
                             0,FALSE,DUPLICATE_SAME_ACCESS)) { reset(); return false; }
        Mapping view(section.value,maxEdge);
        Packet* p=view.ptr;
        if (!p) { reset(); return false; }
        p->version=version;
        p->edge=edge;
        p->page=page;
        p->ev=ev;
        p->succeeded=0;
        p->path[32767]=0;
        if (FAILED(StringCchCopyW(p->path,32768,path)) || !SetEvent(request.value)) {
            reset(); return false;
        }
        const HANDLE wait[]={done.value,process.value,cancel};
        if (WaitForMultipleObjects(cancel?3:2,wait,FALSE,maxEdge==512?3500:10000)!=WAIT_OBJECT_0) {
            reset(); return false;
        }
        last=GetTickCount64();
        if (p->succeeded==0) return false;
        // Copy validated local dimensions only. A decoder must not influence
        // the size of the destination buffer in the host process.
        const int w=p->width,h=p->height,n=p->pages;
        if (p->version!=version || p->succeeded!=1 || w<1 || h<1 || w>edge || h>edge || n<1) {
            reset(); return false;
        }
        memcpy(rgba,p->pixels(),4ull*w*h);
        *width=w; *height=h; *pages=n;
        return true;
    }
};
