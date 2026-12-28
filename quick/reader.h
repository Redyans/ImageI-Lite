#pragma once
#include "archive_worker.h"
#include <vector>
#include <string_view>

// Called by the full-size worker only. Snapshots contain display data and
// never retain handles, absolute child paths or an extracted archive file.
namespace quick_read {
using std::wstring;
enum class Kind { Text, Directory, Archive };
struct Content {
    Kind kind{};
    wstring encoding, note;
    unsigned long long bytes{};
    std::vector<wstring> lines;
    std::vector<quick_archive::Item> items;
};
constexpr DWORD maxText = 512 * 1024;
constexpr size_t maxLines = 16000, maxChildren = 2048;
inline bool isText(const wstring& path) {
    return path.size() >= 4 && !_wcsicmp(path.c_str()+path.size()-4, L".txt");
}
struct File {
    HANDLE value;
    ~File() { if (value != INVALID_HANDLE_VALUE) CloseHandle(value); }
};
struct Find {
    HANDLE value;
    ~Find() { if (value != INVALID_HANDLE_VALUE) FindClose(value); }
};
inline wstring sizeLabel(long long n) {
    if (n < 0) return L"—";
    if (n < 1024) return std::to_wstring(n)+L" B";
    double f = double(n);
    PCWSTR unit = L"KiB";
    for (auto next : {L"KiB",L"MiB",L"GiB",L"TiB",L"PiB"}) {
        f /= 1024.;
        unit = next;
        if (f < 1024.) break;
    }
    wchar_t result[48]{};
    swprintf_s(result,L"%.1f %s",f,unit);
    return result;
}
inline wstring decodeBytes(const unsigned char* data, int length, bool cut, wstring& encoding) {
    if (length==0) {encoding=L"UTF-8";return {};}
    bool le=length>=2 && data[0]==255 && data[1]==254;
    bool be=length>=2 && data[0]==254 && data[1]==255;
    const bool utf8=length>=3 && data[0]==239 && data[1]==187 && data[2]==191;
    int bom=(le || be) ? 2 : utf8 ? 3 : 0;
    if (!bom && length>=8) {
        const int pairs=std::min(length/2,128);
        int a=0,b=0;
        for(int i=0;i<pairs;++i) {
            a+=!data[i*2]; b+=!data[i*2+1];
        }
        le=b>pairs/2 && a==0;
        be=a>pairs/2 && b==0;
    }
    if (le || be) {
        encoding=le ? L"UTF-16 LE" : L"UTF-16 BE";
        wstring s;
        s.reserve(length/2);
        for(int i=bom;i+1<length;i+=2) {
            wchar_t c=wchar_t(data[i+be] | (unsigned(data[i+le])<<8));
            if (!c || (IS_LOW_SURROGATE(c) && (s.empty() || !IS_HIGH_SURROGATE(s.back()))) ||
                (!s.empty() && IS_HIGH_SURROGATE(s.back()) && !IS_LOW_SURROGATE(c))) return {};
            s.push_back(c);
        }
        if (!s.empty() && IS_HIGH_SURROGATE(s.back())) {
            if (!cut) return {};
            s.pop_back();
        }
        return s;
    }
    auto bytes=reinterpret_cast<const char*>(data+bom);
    int size=length-bom;
    if (!size || memchr(bytes,0,size)) return {};
    auto convert=[&](UINT cp)->wstring {
        for(int trim=0;trim<=(cut ? 3 : 0) && trim<size;++trim) {
            int n=MultiByteToWideChar(cp,MB_ERR_INVALID_CHARS,bytes,size-trim,nullptr,0);
            if(!n) continue;
            wstring result(n,0);
            if (MultiByteToWideChar(cp,MB_ERR_INVALID_CHARS,bytes,size-trim,result.data(),n)==n)
                return result;
        }
        return {};
    };
    encoding=L"UTF-8";
    auto s=convert(CP_UTF8);
    if (!s.empty() || utf8) return s;
    encoding=L"GB18030";
    s=convert(54936);
    if(!s.empty()) return s;
    encoding=L"GBK";
    return convert(936);
}
inline void readText(const wstring& path,Content& out,const std::atomic<unsigned>& token,unsigned id) {
    File file{CreateFileW(path.c_str(),GENERIC_READ,FILE_SHARE_READ|FILE_SHARE_WRITE|FILE_SHARE_DELETE,
               nullptr,OPEN_EXISTING,FILE_FLAG_SEQUENTIAL_SCAN|FILE_FLAG_OPEN_REPARSE_POINT,nullptr)};
    BY_HANDLE_FILE_INFORMATION info{};
    if(file.value==INVALID_HANDLE_VALUE || !GetFileInformationByHandle(file.value,&info) ||
       (info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY|FILE_ATTRIBUTE_REPARSE_POINT|FILE_ATTRIBUTE_OFFLINE|
                                 FILE_ATTRIBUTE_RECALL_ON_OPEN|FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS))) {
        out.note=L"无法读取文本，请检查文件权限和本地可用性";return;
    }
    out.bytes=(static_cast<unsigned long long>(info.nFileSizeHigh)<<32)|info.nFileSizeLow;
    std::vector<unsigned char> bytes(size_t(std::min<unsigned long long>(maxText,out.bytes)));
    DWORD n=0;
    while(n<bytes.size() && token==id) {
        DWORD got=0;
        if(!ReadFile(file.value,bytes.data()+n,std::min<DWORD>(65536,DWORD(bytes.size()-n)),&got,nullptr)){
            out.note=L"读取文本失败，请检查文件是否仍然可用";return;
        }
        if(!got)break;
        n+=got;
    }
    if (token!=id)return;
    const bool cut=out.bytes>n;
    auto s=decodeBytes(bytes.data(),int(n),cut,out.encoding);
    if(s.empty()){
        bool blank=n==0 || (n==3 && bytes[0]==239 && bytes[1]==187 && bytes[2]==191) ||
            (n==2 && (bytes[0]==255 || bytes[0]==254) && bytes[1]==(bytes[0]^1));
        out.note=blank ? L"空文本文件" : L"无法识别文本编码，或文件含二进制内容";
        if(!blank)out.encoding.clear();
        return;
    }
    wstring line;
    for(size_t i=0;i<s.size();++i) {
        if(!(i%4096) && token!=id)return;
        wchar_t c=s[i];
        if(c==L'\r'||c==L'\n'){
            if(c==L'\r' && i+1<s.size() && s[i+1]==L'\n') ++i;
            out.lines.push_back(std::move(line));
            line.clear();
            if(out.lines.size()>=maxLines && i+1<s.size()){
                out.note=L"仅预览前 16,000 行";return;
            }
        } else if(c==L'\t') line.append(4-line.size()%4,L' ');
        else line.push_back(c<32 ? L' ' : c);
    }
    if(!line.empty())out.lines.push_back(std::move(line));
    if(cut)out.note=L"仅预览前 512 KiB";
}
inline void directory(const wstring& path,Content& out,const std::atomic<unsigned>& token,unsigned id) {
    wstring mask=path;
    if(mask.back()!=L'\\' && mask.back()!=L'/')mask+=L'\\';
    mask+=L'*';
    WIN32_FIND_DATAW entry{};
    Find search{FindFirstFileExW(mask.c_str(),FindExInfoBasic,&entry,FindExSearchNameMatch,nullptr,0)};
    if(search.value==INVALID_HANDLE_VALUE){
        out.note=GetLastError()==ERROR_FILE_NOT_FOUND ? L"空文件夹" : L"无法列出文件夹，请检查访问权限";return;
    }
    const auto start=GetTickCount64();
    do{
        if(token!=id)return;
        if(!wcscmp(entry.cFileName,L".")||!wcscmp(entry.cFileName,L".."))continue;
        if(out.items.size()>=maxChildren || (GetTickCount64()-start>200 && !out.items.empty())){
            out.note=L"仅显示部分条目";break;
        }
        const bool folder=(entry.dwFileAttributes&FILE_ATTRIBUTE_DIRECTORY)!=0;
        auto size=(static_cast<unsigned long long>(entry.nFileSizeHigh)<<32)|entry.nFileSizeLow;
        out.items.push_back({entry.cFileName,folder ? -1LL : static_cast<long long>(size),folder});
    }while(FindNextFileW(search.value,&entry));
    if(out.note.empty() && GetLastError()!=ERROR_NO_MORE_FILES)out.note=L"未能读取全部条目";
    if(out.items.empty() && out.note.empty())out.note=L"空文件夹";
    std::sort(out.items.begin(),out.items.end(),[](const auto& a,const auto& b){
        if(a.folder!=b.folder)return a.folder;
        return CompareStringOrdinal(a.name.c_str(),-1,b.name.c_str(),-1,TRUE)==CSTR_LESS_THAN;
    });
}
inline std::shared_ptr<Content> load(const wstring& path,bool folder,const std::atomic<unsigned>& token,unsigned id) {
    if(token!=id)return {};
    auto out=std::make_shared<Content>();
    out->kind=folder ? Kind::Directory : isText(path) ? Kind::Text : Kind::Archive;
    try {
        if(folder)directory(path,*out,token,id);
        else if(out->kind==Kind::Text)readText(path,*out,token,id);
        else {
            auto result=quick_archive::preview(path,token,id);
            out->items=std::move(result.items);
            out->note=std::move(result.note);
            if(out->items.empty() && out->note.empty())out->note=L"空压缩包";
        }
    } catch (...) {
        out->note=L"读取失败，请检查文件或文件夹";
    }
    return token==id ? out : nullptr;
}
} // namespace quick_read
