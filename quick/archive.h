#pragma once
// Local metadata preview. No archive member is opened, written, or launched.
// ZIP and CAB read the directory directly to avoid loading all entries for a
// large archive. Other formats use libarchive only when supplied by Windows.
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <algorithm>
#include <array>
#include <atomic>
#include <cstdint>
#include <cstdio>
#include <string>
#include <vector>

namespace quick_archive {
using std::wstring;
struct Item { wstring name; long long size; bool folder; };
struct Listing { std::vector<Item> items; wstring note; };

namespace detail {
enum class Format { Unknown, Zip, Seven, Rar, Cab, Tar, Gzip, Bzip, Xz, Zstd };
inline Format format(const wstring& path) {
    auto suffix=[&](PCWSTR ext) {
        size_t n=wcslen(ext);
        return path.size()>=n && !_wcsicmp(path.c_str()+path.size()-n,ext);
    };
    if (suffix(L".zip")) return Format::Zip;
    if (suffix(L".7z")) return Format::Seven;
    if (suffix(L".rar")) return Format::Rar;
    if (suffix(L".cab")) return Format::Cab;
    if (suffix(L".tar")) return Format::Tar;
    if (suffix(L".tgz") || suffix(L".tar.gz")) return Format::Gzip;
    if (suffix(L".tbz2") || suffix(L".tar.bz2")) return Format::Bzip;
    if (suffix(L".txz") || suffix(L".tar.xz")) return Format::Xz;
    if (suffix(L".tzst") || suffix(L".tar.zst")) return Format::Zstd;
    return Format::Unknown;
}
constexpr size_t maxItems=2048;
constexpr long long maxBytes=8LL<<20;
constexpr long long maxStream=16LL<<20;
constexpr ULONGLONG maxMillis=350;
constexpr wchar_t partial[]=L"仅显示部分条目，已达到预览上限";
constexpr wchar_t failed[]=L"压缩包可能已加密、分卷或损坏，请用默认应用打开";
constexpr wchar_t unavailable[]=L"当前 Windows 缺少此格式的读取组件，请用默认应用打开";

struct Source {
    HANDLE handle;
    const std::atomic<unsigned>& token;
    unsigned id;
    long long length{}, position{}, transferred{};
    ULONGLONG start=GetTickCount64();
    bool limited{};
    std::array<unsigned char,32768> buffer{};
    ~Source() { if (handle!=INVALID_HANDLE_VALUE) CloseHandle(handle); }

    bool active() {
        if (token.load(std::memory_order_relaxed)!=id) return false;
        limited=limited || GetTickCount64()-start>=maxMillis;
        return !limited;
    }
    bool seek(long long offset) {
        if (offset<0 || offset>length || !active()) return false;
        if (position==offset) return true;
        LARGE_INTEGER distance{};
        distance.QuadPart=offset;
        if (!SetFilePointerEx(handle,distance,nullptr,FILE_BEGIN)) return false;
        position=offset;
        return true;
    }
    bool read(unsigned char* dst,DWORD count) {
        if (!active() || count>length-position) return false;
        if (count>maxBytes-transferred) { limited=true; return false; }
        DWORD n{};
        if (!ReadFile(handle,dst,count,&n,nullptr)) return false;
        transferred+=n;
        position+=n;
        return n==count;
    }
    bool at(long long where,unsigned char* dst,DWORD count) {
        return seek(where) && read(dst,count);
    }
};
inline Item entry(wstring name,long long size,bool dir) {
    if (name.size()>512) {
        name.resize(IS_HIGH_SURROGATE(name[511])?511:512);
        name+=L"…";
    }
    for (auto& c:name) {
        if (c<32 || (c>=0x202a && c<=0x202e) || (c>=0x2066 && c<=0x2069)) c=L' ';
    }
    if (!name.empty() && (name.back()==L'/' || name.back()==L'\\')) dir=true;
    if (name.empty()) name=L"（名称无法识别）";
    return {std::move(name),dir || size<0 ? -1LL:size,dir};
}
inline unsigned u16(const unsigned char* b) {
    return unsigned(b[0]) | (unsigned(b[1])<<8);
}
inline unsigned u32(const unsigned char* b) {
    return u16(b) | (u16(b+2)<<16);
}
inline uint64_t u64(const unsigned char* b) {
    return u32(b) | (uint64_t(u32(b+4))<<32);
}
inline wstring zipName(const unsigned char* bytes,int n,bool utf8) {
    for (UINT cp:{UINT(CP_UTF8),UINT(54936),UINT(CP_OEMCP)}) {
        auto src=reinterpret_cast<const char*>(bytes);
        DWORD flags=cp==CP_OEMCP ? 0:MB_ERR_INVALID_CHARS;
        int len=MultiByteToWideChar(cp,flags,src,n,nullptr,0);
        if (len>0) {
            wstring result(len,0);
            if (MultiByteToWideChar(cp,flags,src,n,result.data(),len)==len) return result;
        }
        if (utf8) break;
    }
    return {};
}

// One fixed-size lookback and one bounded central-directory read. Compressed
// payloads, local headers, comments and data descriptors do not need decoding.
inline bool zip(Source& file,Listing& out) {
    auto length=file.length;
    if (length<22) return false;
    size_t tail=size_t(std::min<long long>(length,65535+22));
    std::vector<unsigned char> data(tail);
    if (!file.at(length-tail,data.data(),DWORD(tail))) return false;
    size_t pos=tail-22;
    for (;;) {
        if (u32(&data[pos])==0x06054b50 && pos+22+u16(&data[pos+20])==tail) break;
        if (pos==0) return false;
        --pos;
    }
    const auto* footer=&data[pos];
    if (u32(footer+4) || u16(footer+8)!=u16(footer+10)) return false;
    uint64_t count=u16(footer+10), bytes=u32(footer+12), offset=u32(footer+16);
    uint64_t end=uint64_t(length)-tail+pos;
    if (count==65535 || bytes==0xffffffffu || offset==0xffffffffu) {
        unsigned char locator[20]{},header[56]{};
        if (end>=20 && file.at(end-20,locator,sizeof(locator)) && u32(locator)==0x07064b50) {
            if (u32(locator+4) || u32(locator+16)!=1 || u64(locator+8)>end-20) return false;
            end=u64(locator+8);
            if (!file.at(end,header,sizeof(header)) || u32(header)!=0x06064b50 ||
                u64(header+4)<44 || u64(header+16) || u64(header+24)!=u64(header+32)) return false;
            count=u64(header+32); bytes=u64(header+40); offset=u64(header+48);
        }
    }
    if (offset>end || bytes>end-offset || count>bytes/46) return false;
    if (!count) return bytes==0;
    data.resize(size_t(std::min<uint64_t>(bytes,1<<20)));
    if (!file.at(offset,data.data(),DWORD(data.size()))) return false;
    size_t i=0;
    bool encrypted=false;
    for (uint64_t k=0;k<count;++k) {
        if (!file.active()) return false;
        if (k==maxItems || data.size()-i<46) {
            if (k!=maxItems && data.size()==bytes) return false;
            out.note=partial; return true;
        }
        auto p=&data[i];
        if (u32(p)!=0x02014b50) return false;
        unsigned n=u16(p+28),extra=u16(p+30),record=46+n+extra+u16(p+32);
        if (!n || record>bytes-i) return false;
        if (record>data.size()-i) {out.note=partial;return true;}
        uint64_t size=u32(p+24);
        auto name=zipName(p+46,n,(u16(p+8)&0x800)!=0);
        encrypted|=(u16(p+8)&1)!=0;
        const auto* block=p+46+n;
        while (extra>=4) {
            unsigned type=u16(block), len=u16(block+2);
            if (len>extra-4) return false;
            if (type==1 && len>=8 && size==0xffffffffu) size=u64(block+4);
            block+=4+len;
            extra-=4+len;
        }
        bool folder=(u32(p+38)&0x10)!=0 || (u16(p+40)&0xf000)==0x4000;
        out.items.push_back(entry(std::move(name),size<=INT64_MAX?static_cast<long long>(size):-1,folder));
        i+=record;
    }
    if (encrypted) out.note=L"含加密条目，仅显示目录";
    return true;
}

// CAB has a flat CFFILE table. Reading it directly also preserves names in
// the local ANSI code page written by older versions of makecab.
inline bool cab(Source& file, Listing& out) {
    unsigned char header[36]{};
    if (!file.at(0, header, sizeof(header)) || u32(header) != 0x4643534d) return false;
    const unsigned size = u32(header+8), offset = u32(header+16), count = u16(header+28);
    if (size > file.length || offset < sizeof(header) || offset > size || count > (size-offset)/17)
        return false;
    if (!count) return true;
    std::vector<unsigned char> data(std::min<unsigned>(size-offset, 1u<<20));
    if (!file.at(offset, data.data(), DWORD(data.size()))) return false;
    size_t i = 0;
    for (unsigned k = 0; k < count; ++k) {
        if (!file.active()) return false;
        if (k >= maxItems || data.size()-i < 17) {
            if (k < maxItems && data.size() == size-offset) return false;
            out.note = partial;
            return true;
        }
        auto p = data.data()+i;
        auto name = p+16;
        auto end = static_cast<const unsigned char*>(memchr(name, 0, data.size()-i-16));
        if (!end) {
            if (data.size() == size-offset) return false;
            out.note = partial;
            return true;
        }
        if (end == name) return false;
        unsigned attr = u16(p+14);
        auto label = zipName(name, int(end-name), (attr & 0x80) != 0);
        out.items.push_back(entry(std::move(label), u32(p), (attr & 0x10) != 0));
        i = size_t(end-data.data()) + 1;
    }
    return true;
}

// Resolve only the requested in-process reader. In particular, never enable
// "all filters": some builds may try an external program for missing codecs.
using ReadFn=intptr_t(*)(void*,void*,const void**);
using SkipFn=long long(*)(void*,void*,long long);
using SeekFn=long long(*)(void*,void*,long long,int);
using LifeFn=int(*)(void*,void*);
using EnableFn=int(*)(void*);
struct Native {
    HMODULE dll=LoadLibraryExW(L"archiveint.dll",nullptr,LOAD_LIBRARY_SEARCH_SYSTEM32);
    template<class T> T get(const char* name) const {
        return dll?reinterpret_cast<T>(GetProcAddress(dll,name)):nullptr;
    }
    void* (*create)()=get<decltype(create)>("archive_read_new");
    int (*release)(void*)=get<decltype(release)>("archive_read_free");
    int (*setSeek)(void*,SeekFn)=get<decltype(setSeek)>("archive_read_set_seek_callback");
    int (*open)(void*,void*,LifeFn,ReadFn,SkipFn,LifeFn)=get<decltype(open)>("archive_read_open2");
    int (*next)(void*,void**)=get<decltype(next)>("archive_read_next_header");
    PCWSTR (*path)(void*)=get<decltype(path)>("archive_entry_pathname_w");
    const char* (*utf8)(void*)=get<decltype(utf8)>("archive_entry_pathname_utf8");
    unsigned (*mode)(void*)=get<decltype(mode)>("archive_entry_filetype");
    long long (*size)(void*)=get<decltype(size)>("archive_entry_size");
    int (*hasSize)(void*)=get<decltype(hasSize)>("archive_entry_size_is_set");
    long long (*consumed)(void*,int)=get<decltype(consumed)>("archive_filter_bytes");
    int (*encrypted)(void*)=get<decltype(encrypted)>("archive_entry_is_encrypted");
    bool ready() const {
        return create && release && setSeek && open && next && (path || utf8) && mode && size && hasSize && consumed;
    }
    ~Native(){if(dll) FreeLibrary(dll);}
};
inline intptr_t readBlock(void*,void* ctx,const void** data) {
    auto& file=*static_cast<Source*>(ctx);
    auto n=DWORD(std::min<long long>(file.buffer.size(),file.length-file.position));
    if (!n) return 0;
    if (!file.read(file.buffer.data(),n)) return -1;
    *data=file.buffer.data();
    return n;
}
inline long long seekBlock(void*,void* ctx,long long offset,int origin) {
    auto& file=*static_cast<Source*>(ctx);
    long long base=origin==SEEK_CUR ? file.position:origin==SEEK_END ? file.length:0;
    if ((origin!=SEEK_SET && origin!=SEEK_CUR && origin!=SEEK_END) ||
        offset < -base || offset>file.length-base || !file.seek(base+offset)) return -1;
    return file.position;
}
inline long long skipBlock(void* a,void* ctx,long long bytes) {
    if (bytes<=0) return 0;
    return seekBlock(a,ctx,bytes,SEEK_CUR)<0 ? -1:bytes;
}
inline bool native(Source& file,Format fmt,Listing& out) {
    static const Native api;
    if (!api.ready()) {out.note=unavailable;return false;}
    const char* type="archive_read_support_format_tar";
    const char* filter=nullptr;
    switch(fmt){
        case Format::Rar:type="archive_read_support_format_rar";break;
        case Format::Seven:type="archive_read_support_format_7zip";break;
        case Format::Gzip:filter="archive_read_support_filter_gzip";break;
        case Format::Bzip:filter="archive_read_support_filter_bzip2";break;
        case Format::Xz:filter="archive_read_support_filter_xz";break;
        case Format::Zstd:filter="archive_read_support_filter_zstd";break;
        default:break;
    }
    auto enable=api.get<EnableFn>(type);
    auto codec=filter?api.get<EnableFn>(filter):nullptr;
    if (!enable || (filter && !codec)) {out.note=unavailable;return false;}
    void* a=api.create();
    if (!a) return false;
    struct Close { void* a; ~Close(){api.release(a);} } close{a};
    if (enable(a)!=0 || (codec && codec(a)!=0)) {out.note=unavailable;return false;}
    if (fmt==Format::Rar) {
        auto rar5=api.get<EnableFn>("archive_read_support_format_rar5");
        if (rar5) rar5(a);
    }
    if (api.setSeek(a,seekBlock)!=0 ||
        api.open(a,&file,nullptr,readBlock,skipBlock,nullptr)!=0) return false;
    bool encrypted=false;
    while (file.active()) {
        void* e=nullptr;
        int result=api.next(a,&e);
        if (result==1) {
            if (encrypted) out.note=L"含加密条目，仅显示目录";
            return true;
        }
        // ARCHIVE_WARN can accompany a valid header with a legacy pathname.
        if ((result!=0 && result!=-20) || !e) return false;
        long long size=api.hasSize(e)?api.size(e):-1;
        wstring name;
        if (auto wide=api.path?api.path(e):nullptr) name.assign(wide,wcsnlen(wide,513));
        if (name.empty() && api.utf8) {
            if(auto text=api.utf8(e))
                name=zipName(reinterpret_cast<const unsigned char*>(text),int(strnlen(text,2048)),true);
        }
        const bool folder=(api.mode(e)&0170000)==0040000;
        out.items.push_back(entry(std::move(name),size,folder));
        encrypted|=api.encrypted && api.encrypted(e)>0;
        if (out.items.size()>=maxItems) {out.note=partial;return true;}
        if (filter) {
            // A wrapped tar must stream through intervening compressed bytes.
            // Stop before crossing a large member. No data is extracted to disk.
            auto used=api.consumed(a,0);
            if (used<0 || used>=maxStream || (!folder && (size<0 || size>maxStream-used))) {
                out.note=L"仅预览压缩流前 16 MiB 内的目录";
                return true;
            }
        }
    }
    return false;
}
} // namespace detail

inline bool supports(const wstring& path) {
    return detail::format(path)!=detail::Format::Unknown;
}
inline Listing list(const wstring& path,const std::atomic<unsigned>& generation,unsigned id) {
    using namespace detail;
    Listing out;
    auto fmt=format(path);
    if (generation!=id || fmt==Format::Unknown) return out;
    Source file{CreateFileW(path.c_str(),GENERIC_READ,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,
        nullptr,OPEN_EXISTING,FILE_FLAG_OPEN_REPARSE_POINT,nullptr),generation,id};
    BY_HANDLE_FILE_INFORMATION info{};
    if (file.handle==INVALID_HANDLE_VALUE || !GetFileInformationByHandle(file.handle,&info) ||
        info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY|FILE_ATTRIBUTE_REPARSE_POINT|FILE_ATTRIBUTE_OFFLINE|
            FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS|FILE_ATTRIBUTE_RECALL_ON_OPEN) ||
        info.nFileSizeHigh>0x7fffffffu) {
        out.note=L"无法读取压缩包，请检查权限及本地可用性";return out;
    }
    file.length=(static_cast<long long>(info.nFileSizeHigh)<<32)|info.nFileSizeLow;
    bool ok=fmt==Format::Zip ? zip(file,out) : fmt==Format::Cab ? cab(file,out) : native(file,fmt,out);
    if (generation!=id) return {};
    if (!ok && out.note.empty()) out.note=file.limited ? partial : failed;
    return out;
}
} // namespace quick_archive
