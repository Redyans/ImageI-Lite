#pragma once
#include "archive.h"
#include "../shell/channel.h"

// Only the Windows archive reader needs isolation. It can allocate a large
// dictionary or spend time inside one call before the next read callback.
// Pass just one anonymous section, never the path on a command line.
namespace quick_archive {
namespace worker {
struct Entry {
    wchar_t name[514];
    long long size;
    DWORD folder;
};
struct Packet {
    DWORD version, count;
    wchar_t path[32768], note[128];
    Entry entries[detail::maxItems];
};
constexpr DWORD version = 0x49494101;
struct View {
    Packet* p;
    explicit View(HANDLE h) : p(static_cast<Packet*>(MapViewOfFile(
        h, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, sizeof(Packet)))) {}
    ~View() { if (p) UnmapViewOfFile(p); }
};
inline bool run(const wstring& path, const std::atomic<unsigned>& token, unsigned id, Listing& result) {
    using namespace imagei_channel_detail;
    if (path.size() >= 32768 || token != id) return false;
    Handle job, map;
    job.value = CreateJobObjectW(nullptr, nullptr);
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE |
        JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.ProcessMemoryLimit = 128ull << 20;
    if (!job.value || !SetInformationJobObject(job.value, JobObjectExtendedLimitInformation,
                                                &limits, sizeof(limits))) return false;
    SECURITY_ATTRIBUTES security{sizeof(security), nullptr, TRUE};
    map.value = CreateFileMappingW(INVALID_HANDLE_VALUE, &security, PAGE_READWRITE, 0, sizeof(Packet), nullptr);
    if (!map.value) return false;
    View view(map.value);
    auto p = view.p;
    if (!p) return false;
    p->version = worker::version;
    wcscpy_s(p->path, path.c_str());
    SIZE_T bytes{};
    InitializeProcThreadAttributeList(nullptr, 1, 0, &bytes);
    HeapBuffer storage(bytes);
    StartupAttributes attrs;
    auto list = static_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(storage.ptr);
    if (!list || !InitializeProcThreadAttributeList(list, 1, 0, &bytes)) return false;
    attrs.ptr = list;
    if (!UpdateProcThreadAttribute(list, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &map.value,
                                   sizeof(map.value), nullptr, nullptr)) return false;
    STARTUPINFOEXW si{};
    si.StartupInfo.cb = sizeof(si);
    si.lpAttributeList = attrs.ptr;
    PROCESS_INFORMATION pi{};
    std::vector<wchar_t> exe(32768);
    DWORD length = GetModuleFileNameW(nullptr, exe.data(), DWORD(exe.size()));
    if (!length || length >= exe.size() || token != id) return false;
    auto command = L"\"" + wstring(exe.data()) + L"\" --archive-list " +
        std::to_wstring(reinterpret_cast<uintptr_t>(map.value));
    if (!CreateProcessW(exe.data(), command.data(), nullptr, nullptr, TRUE, EXTENDED_STARTUPINFO_PRESENT |
                         CREATE_NO_WINDOW | CREATE_SUSPENDED, nullptr, nullptr, &si.StartupInfo, &pi)) return false;
    Handle process, thread;
    process.value = pi.hProcess;
    thread.value = pi.hThread;
    if (!AssignProcessToJobObject(job.value, process.value)) {
        TerminateProcess(process.value, 1);
        return false;
    }
    if (ResumeThread(thread.value) == DWORD(-1)) return false;
    const auto start = GetTickCount64();
    while (token == id) {
        DWORD state = WaitForSingleObject(process.value, 32);
        if (state == WAIT_OBJECT_0) break;
        if (state != WAIT_TIMEOUT || GetTickCount64() - start >= 1500) return false;
    }
    DWORD code{};
    if (token != id || !GetExitCodeProcess(process.value, &code) || code ||
        p->version != worker::version || p->count > detail::maxItems || p->note[127]) return false;
    result.note = p->note;
    for (DWORD i = 0; i < p->count; ++i) {
        const auto& item = p->entries[i];
        if (item.name[513]) return false;
        result.items.push_back(detail::entry(item.name, item.size, item.folder != 0));
    }
    return true;
}
} // namespace worker

inline Listing preview(const wstring& path, const std::atomic<unsigned>& generation, unsigned id) {
    auto format = detail::format(path);
    if (format == detail::Format::Zip || format == detail::Format::Cab) return list(path, generation, id);
    Listing result;
    if (!worker::run(path, generation, id, result))
        return {{}, L"压缩包读取超时或超出资源限制，请用默认应用打开"};
    return result;
}
} // namespace quick_archive
