#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#define UNICODE
#define _UNICODE
#include <windows.h>
#include <algorithm>
#include <string>
#include <vector>

// Render the parsed content without loading an Office application or a Shell
// preview handler. Each call owns its GDI objects and uses no persistent window.
extern "C" int imagei_office_draw(const wchar_t* title, const wchar_t* text,
    unsigned kind, unsigned edge, unsigned page, unsigned pages,
    unsigned char* out, unsigned* width, unsigned* height) noexcept {
    if(!title || !text || !out || !width || !height || !edge || edge>2560) return 0;
    const unsigned baseW=kind ? 1280 : 960, baseH=kind ? 800 : 1280;
    *width=std::max(1u,edge*baseW/std::max(baseW,baseH));
    *height=std::max(1u,edge*baseH/std::max(baseW,baseH));
    HDC dc=CreateCompatibleDC(nullptr);
    if(!dc) return 0;
    BITMAPINFO info{};
    info.bmiHeader={sizeof(BITMAPINFOHEADER),LONG(*width),-LONG(*height),1,32,BI_RGB};
    void* bits{};
    HBITMAP image=CreateDIBSection(dc,&info,DIB_RGB_COLORS,&bits,nullptr,0);
    if(!image || !bits){if(image)DeleteObject(image);DeleteDC(dc);return 0;}
    const auto old=SelectObject(dc,image);
    const double scale=double(*width)/baseW;
    auto px=[scale](int n){return std::max(1,int(n*scale+.5));};
    RECT all{0,0,LONG(*width),LONG(*height)};
    FillRect(dc,&all,static_cast<HBRUSH>(GetStockObject(WHITE_BRUSH)));
    SetBkMode(dc,TRANSPARENT);
    SetTextColor(dc,RGB(28,38,53));
    auto font=[&](int size,int weight){return CreateFontW(-px(size),0,0,0,weight,FALSE,FALSE,FALSE,
        DEFAULT_CHARSET,OUT_DEFAULT_PRECIS,CLIP_DEFAULT_PRECIS,ANTIALIASED_QUALITY,
        DEFAULT_PITCH|FF_DONTCARE,L"Microsoft YaHei UI");};
    HFONT heading=font(27,FW_SEMIBOLD), body=font(kind==2 ? 17 : 23,FW_NORMAL), note=font(18,FW_NORMAL);
    const auto oldFont=SelectObject(dc,heading);
    RECT top{px(42),px(26),LONG(*width)-px(42),px(70)};
    DrawTextW(dc,title,-1,&top,DT_SINGLELINE|DT_END_ELLIPSIS|DT_NOPREFIX);
    HPEN pen=CreatePen(PS_SOLID,1,RGB(214,221,231));
    const auto oldPen=SelectObject(dc,pen);
    MoveToEx(dc,px(42),px(87),nullptr); LineTo(dc,LONG(*width)-px(42),px(87));
    SelectObject(dc,body);
    if(kind==2){
        std::wstring source(text);
        std::vector<std::vector<std::wstring>> table;
        size_t begin=0;
        while(begin<source.size() && table.size()<25){
            size_t end=source.find(L'\n',begin);
            if(end==std::wstring::npos)end=source.size();
            auto row=source.substr(begin,end-begin);
            std::vector<std::wstring> cells;
            size_t at=0;
            do {
                auto stop=row.find(L'\t',at);
                if(stop==std::wstring::npos)stop=row.size();
                cells.push_back(row.substr(at,stop-at)); at=stop+1;
            }while(at<=row.size() && cells.size()<9);
            table.push_back(std::move(cells));begin=end+1;
        }
        unsigned columns=1;
        for(const auto& row:table) columns=std::max(columns,unsigned(row.size()));
        int left=px(42),right=LONG(*width)-px(42),y=px(106),height=px(24);
        for(size_t row=0;row<table.size();++row){
            for(unsigned col=0;col<columns;++col){
                RECT cell{left+(right-left)*int(col)/int(columns),y+int(row)*height,
                    left+(right-left)*int(col+1)/int(columns),y+int(row+1)*height};
                if(row==0 || col==0){auto brush=CreateSolidBrush(RGB(238,244,249));FillRect(dc,&cell,brush);DeleteObject(brush);}
                MoveToEx(dc,cell.left,cell.top,nullptr);LineTo(dc,cell.right,cell.top);LineTo(dc,cell.right,cell.bottom);
                MoveToEx(dc,cell.left,cell.top,nullptr);LineTo(dc,cell.left,cell.bottom);LineTo(dc,cell.right,cell.bottom);
                cell.left+=px(5);cell.right-=px(4);
                if(col<table[row].size())DrawTextW(dc,table[row][col].c_str(),-1,&cell,DT_SINGLELINE|DT_VCENTER|DT_END_ELLIPSIS|DT_NOPREFIX);
            }
        }
    }else{
        RECT area{px(44),px(108),LONG(*width)-px(44),LONG(*height)-px(76)};
        DrawTextW(dc,text,-1,&area,DT_LEFT|DT_TOP|DT_NOPREFIX|DT_EXPANDTABS);
    }
    SelectObject(dc,note);SetTextColor(dc,RGB(103,115,130));
    std::wstring footer=L"内容预览 · 排版简化    "+std::to_wstring(page+1)+L" / "+std::to_wstring(pages);
    RECT bottom{px(42),LONG(*height)-px(51),LONG(*width)-px(42),LONG(*height)-px(18)};
    DrawTextW(dc,footer.c_str(),-1,&bottom,DT_SINGLELINE|DT_END_ELLIPSIS|DT_NOPREFIX);
    GdiFlush();
    const auto* src=static_cast<unsigned char*>(bits);
    for(size_t i=0,n=size_t(*width)* *height*4;i<n;i+=4){out[i]=src[i+2];out[i+1]=src[i+1];out[i+2]=src[i];out[i+3]=255;}
    SelectObject(dc,oldFont);SelectObject(dc,oldPen);SelectObject(dc,old);
    DeleteObject(heading);DeleteObject(body);DeleteObject(note);DeleteObject(pen);DeleteObject(image);DeleteDC(dc);
    return 1;
}
