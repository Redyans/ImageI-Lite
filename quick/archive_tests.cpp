// Run from the project root using an x64 MSVC developer prompt:
// cl /nologo /std:c++17 /utf-8 /EHsc /MT /O2 quick\archive_tests.cpp /Fotarget\archive_tests.obj /Fetarget\archive_tests.exe
// Optional additional arguments: paths of real archives to list for diagnostics.
#include "archive.h"
#include <cassert>
#include <filesystem>
#include <fstream>
#include <chrono>
using namespace quick_archive;
namespace {
using Bytes=std::vector<unsigned char>;
void word(Bytes& b, unsigned v) { b.push_back((unsigned char)v); b.push_back((unsigned char)(v>>8)); }
void dword(Bytes& b, unsigned v) { word(b,v);word(b,v>>16); }
void qword(Bytes& b, uint64_t v) { dword(b,unsigned(v));dword(b,unsigned(v>>32)); }
void central(Bytes& b, const std::string& name, unsigned size, unsigned flags=0x800) {
    dword(b,0x02014b50);word(b,45);word(b,45);word(b,flags);word(b,0);
    dword(b,0);dword(b,0);dword(b,0);dword(b,size);
    word(b,unsigned(name.size()));word(b,size==0xffffffffu ? 12:0);
    b.resize(b.size()+14);
    b.insert(b.end(),name.begin(),name.end());
    if (size==0xffffffffu) {word(b,1);word(b,8);qword(b,9000000000ULL);}
}
void finish(Bytes& b,unsigned count,bool large=false) {
    unsigned size=unsigned(b.size());
    if (large) {
        dword(b,0x06064b50);qword(b,44);dword(b,0);qword(b,0);
        qword(b,count);qword(b,count);qword(b,size);qword(b,0);
        dword(b,0x07064b50);dword(b,0);qword(b,size);dword(b,1);
        count=65535;size=0xffffffff;
    }
    dword(b,0x06054b50);dword(b,0);word(b,count);word(b,count);
    dword(b,size);dword(b,0);word(b,0);
}
Listing test(const Bytes& b,unsigned id=1,PCWSTR ext=L".ZIP") {
    auto path=std::filesystem::temp_directory_path() /
        (L"目录 预览-"+std::to_wstring(GetCurrentProcessId())+ext);
    std::ofstream(path,std::ios::binary).write(reinterpret_cast<const char*>(b.data()),b.size());
    std::atomic<unsigned> generation{1};
    auto result=list(path.wstring(),generation,id);
    assert(std::filesystem::remove(path));
    return result;
}
}
int wmain(int argc,wchar_t** argv) {
    for (auto ext:{L".ZIP",L".rar",L".7z",L".tgz",L".tar",L".tar.gz",L".tar.bz2",L".tar.xz",L".tar.zst",L".cab"})
        assert(supports(wstring(L"临时 目录")+ext));
    assert(!supports(L"x.zip.exe") && !supports(L"x.gzip") && !supports(L"folder.zip\\file"));
    Bytes empty;
    finish(empty,0);
    auto noItems=test(empty);
    assert(noItems.items.empty() && noItems.note.empty());
    Bytes zip;
    central(zip,u8"设计/",0);
    central(zip,u8"设计/图像.jpg",42);
    central(zip,"\xd6\xd0\xce\xc4",20,0);
    central(zip,"bad\nname",32);
    finish(zip,4);
    auto entries=test(zip);
    assert(entries.note.empty() && entries.items.size()==4);
    assert(entries.items[0].folder && entries.items[0].size==-1);
    assert(entries.items[1].name==L"设计/图像.jpg" && entries.items[1].size==42);
    assert(entries.items[2].name==L"中文");
    assert(entries.items[3].name==L"bad name");
    assert(test(zip,0).items.empty());
    zip[0]=0;
    assert(!test(zip).note.empty());
    Bytes large;
    central(large,"movie",0xffffffffu,0x801);
    finish(large,1,true);
    auto item=test(large);
    assert(item.items.size()==1 && item.items[0].size==9000000000LL && !item.note.empty());
    Bytes many;
    for (int i=0;i<30000;++i) central(many,"Hello",123);
    finish(many,30000);
    auto bounded=test(many);
    assert(bounded.items.size()==2048 && !bounded.note.empty());
    Bytes cabinet{'M','S','C','F'};
    cabinet.resize(36);
    cabinet[16]=36;
    cabinet[28]=1;
    dword(cabinet,80);
    cabinet.resize(52);
    for (unsigned char c : {0xd1,0xf9,0xb1,0xbe,0}) cabinet.push_back(c);
    cabinet[8]=static_cast<unsigned char>(cabinet.size());
    auto cabResult=test(cabinet,1,L".cab");
    assert(cabResult.items.size()==1 && cabResult.items[0].name==L"样本" && cabResult.items[0].size==80);
    cabinet.back()='X';
    assert(!test(cabinet,1,L".cab").note.empty());
    puts("PASS: archive filters, CAB, empty, Unicode, GBK, ZIP64, encryption, broken records, cancellation and limit");
    std::atomic<unsigned> generation{1};
    for (int i=1;i<argc;++i) {
        auto start=std::chrono::steady_clock::now();
        auto result=list(argv[i],generation,1);
        auto elapsed=std::chrono::duration<double,std::milli>(std::chrono::steady_clock::now()-start).count();
        printf("archive %d: entries=%zu, note=%zu, %.2f ms\n",i,result.items.size(),result.note.size(),elapsed);
        for (size_t j=0;j<std::min<size_t>(result.items.size(),4);++j) {
            char name[2049]{};
            const auto& e=result.items[j];
            WideCharToMultiByte(CP_UTF8,0,e.name.c_str(),-1,name,sizeof(name),nullptr,nullptr);
            printf("%s %lld %s\n",name,e.size,e.folder?"dir":"file");
        }
        if (result.items.empty()) return 2;
    }
}
