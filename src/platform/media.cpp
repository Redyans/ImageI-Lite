// Called only on worker threads. Keep the Windows decoders and all their
// apartment-bound objects local. Never invoke Shell extraction from our provider.
#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <roapi.h>
#include <vector>
#include <shobjidl.h>
#include <shlwapi.h>
#include <wincodec.h>
#include <d3d11.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mfreadwrite.h>
#pragma comment(lib, "mfuuid.lib")
#include <d2d1_3.h>
#include <winrt/Windows.Foundation.Collections.h>
#include <winrt/Windows.Storage.h>
#include <winrt/Windows.Storage.Streams.h>
#include <winrt/Windows.Data.Pdf.h>
#include <winrt/Windows.Media.Editing.h>
#include <winrt/Windows.Media.MediaProperties.h>
#include <algorithm>
#include <cmath>

using namespace winrt;
using namespace winrt::Windows::Storage;
using namespace winrt::Windows::Storage::Streams;

namespace {
struct Apartment {
    HRESULT hr = RoInitialize(RO_INIT_MULTITHREADED);
    ~Apartment() { if (SUCCEEDED(hr)) RoUninitialize(); }
};

// Read one frame directly instead of constructing a media composition for
// every file. Resolve the optional media components lazily for Windows N.
// This runs in an isolated decoder process with a short idle lifetime.
struct MediaRuntime {
    HMODULE platform = LoadLibraryExW(L"mfplat.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
    HMODULE readers = LoadLibraryExW(L"mfreadwrite.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
    template<class T> static T symbol(HMODULE library, const char* name) {
        return library ? reinterpret_cast<T>(GetProcAddress(library,name)) : nullptr;
    }
    decltype(&MFStartup) start = symbol<decltype(&MFStartup)>(platform,"MFStartup");
    decltype(&MFShutdown) stop = symbol<decltype(&MFShutdown)>(platform,"MFShutdown");
    decltype(&MFCreateAttributes) attributes = symbol<decltype(&MFCreateAttributes)>(platform,"MFCreateAttributes");
    decltype(&MFCreateMediaType) type = symbol<decltype(&MFCreateMediaType)>(platform,"MFCreateMediaType");
    decltype(&MFCreateSourceReaderFromURL) open = symbol<decltype(&MFCreateSourceReaderFromURL)>(readers,"MFCreateSourceReaderFromURL");
    bool ready = start && stop && attributes && type && open && SUCCEEDED(start(MF_VERSION,MFSTARTUP_FULL));
    ~MediaRuntime(){
        if (ready) stop();
        if (readers) FreeLibrary(readers);
        if (platform) FreeLibrary(platform);
    }
};

struct Image {
    BYTE* out;
    UINT edge;
    int* width;
    int* height;

    void dimensions(double w, double h, bool enlarge) {
        if (!(w>0 && h>0 && w<1e8 && h<1e8)) throw hresult_invalid_argument();
        auto ratio = edge / std::max(w,h);
        if (!enlarge) ratio = std::min(ratio, 1.);
        *width = std::clamp(int(std::round(w * ratio)),1,int(edge));
        *height = std::clamp(int(std::round(h * ratio)),1,int(edge));
    }

    void copy(IWICImagingFactory* factory, IWICBitmapSource* src) {
        UINT w{},h{};
        check_hresult(src->GetSize(&w,&h));
        dimensions(w,h,false);
        com_ptr<IWICBitmapScaler> scaled;
        if (w!=UINT(*width) || h!=UINT(*height)) {
            check_hresult(factory->CreateBitmapScaler(scaled.put()));
            check_hresult(scaled->Initialize(src,*width,*height,WICBitmapInterpolationModeLinear));
            src=scaled.get();
        }
        com_ptr<IWICBitmapSource> rgba;
        check_hresult(WICConvertBitmapSource(GUID_WICPixelFormat32bppRGBA,src,rgba.put()));
        check_hresult(rgba->CopyPixels(nullptr,4 * *width,4 * *width * *height,out));
    }

    void cached(const wchar_t* path) {
        com_ptr<IShellItemImageFactory> item;
        check_hresult(SHCreateItemFromParsingName(path,nullptr,IID_PPV_ARGS(item.put())));
        struct Bitmap {
            HBITMAP handle{};
            ~Bitmap() { if (handle) DeleteObject(handle); }
        } bitmap;
        check_hresult(item->GetImage({LONG(edge),LONG(edge)},
            SIIGBF_INCACHEONLY | SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK, &bitmap.handle));
        auto factory = create_instance<IWICImagingFactory>(CLSID_WICImagingFactory);
        com_ptr<IWICBitmap> src;
        check_hresult(factory->CreateBitmapFromHBITMAP(bitmap.handle,nullptr,WICBitmapUsePremultipliedAlpha,src.put()));
        copy(factory.get(),src.get());
    }

    void encoded(IRandomAccessStream const& stream) {
        stream.Seek(0);
        if (stream.Size()==0 || stream.Size()>96*1024*1024) throw hresult_invalid_argument();
        auto length=uint32_t(stream.Size());
        DataReader reader(stream.GetInputStreamAt(0));
        if (reader.LoadAsync(length).get()!=length) throw hresult_invalid_argument();
        std::vector<uint8_t> data(length);
        reader.ReadBytes(data);
        auto factory = create_instance<IWICImagingFactory>(CLSID_WICImagingFactory);
        com_ptr<IWICStream> bytes;
        check_hresult(factory->CreateStream(bytes.put()));
        check_hresult(bytes->InitializeFromMemory(data.data(),length));
        com_ptr<IWICBitmapDecoder> decoder;
        check_hresult(factory->CreateDecoderFromStream(bytes.get(),nullptr,WICDecodeMetadataCacheOnDemand,decoder.put()));
        com_ptr<IWICBitmapFrameDecode> frame;
        check_hresult(decoder->GetFrame(0,frame.put()));
        copy(factory.get(),frame.get());
    }

    void pdf(const wchar_t* path,int pageIndex,int* count) {
        using namespace winrt::Windows::Data::Pdf;
        auto file = StorageFile::GetFileFromPathAsync(path).get();
        auto pdf = PdfDocument::LoadFromFileAsync(file).get();
        *count = int(pdf.PageCount());
        if (pageIndex<0 || pageIndex>=*count) throw hresult_invalid_argument();
        auto page = pdf.GetPage(pageIndex);
        auto size = page.Size();
        dimensions(size.Width,size.Height,true);
        PdfPageRenderOptions options;
        options.DestinationWidth(*width);
        options.DestinationHeight(*height);
        InMemoryRandomAccessStream stream;
        page.RenderToStreamAsync(stream,options).get();
        page.Close();
        encoded(stream);
    }

    void firstFrame(const wchar_t* path) {
        static MediaRuntime mf;
        if (!mf.ready) throw hresult_error(E_NOTIMPL);
        com_ptr<IMFAttributes> attrs;
        check_hresult(mf.attributes(attrs.put(),2));
        check_hresult(attrs->SetUINT32(MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,TRUE));
        check_hresult(attrs->SetUINT32(MF_SOURCE_READER_DISCONNECT_MEDIASOURCE_ON_SHUTDOWN,TRUE));
        com_ptr<IMFSourceReader> reader;
        check_hresult(mf.open(path,attrs.get(),reader.put()));
        constexpr DWORD stream=DWORD(MF_SOURCE_READER_FIRST_VIDEO_STREAM);
        check_hresult(reader->SetStreamSelection(DWORD(MF_SOURCE_READER_ALL_STREAMS),FALSE));
        check_hresult(reader->SetStreamSelection(stream,TRUE));
        com_ptr<IMFMediaType> type;
        check_hresult(mf.type(type.put()));
        check_hresult(type->SetGUID(MF_MT_MAJOR_TYPE,MFMediaType_Video));
        check_hresult(type->SetGUID(MF_MT_SUBTYPE,MFVideoFormat_RGB32));
        check_hresult(reader->SetCurrentMediaType(stream,nullptr,type.get()));
        com_ptr<IMFMediaType> actual;
        check_hresult(reader->GetCurrentMediaType(stream,actual.put()));
        UINT32 w{},h{};
        check_hresult(MFGetAttributeSize(actual.get(),MF_MT_FRAME_SIZE,&w,&h));
        if (!w || !h || uint64_t(w)*h>16ull*1024*1024 ||
            MFGetAttributeUINT32(actual.get(),MF_MT_VIDEO_ROTATION,0)) throw hresult_invalid_argument();
        dimensions(w,h,false);
        com_ptr<IMFSample> sample;
        for(int i=0;i<8 && !sample;++i) {
            DWORD flags{};
            check_hresult(reader->ReadSample(stream,0,nullptr,&flags,nullptr,sample.put()));
            if(flags&(MF_SOURCE_READERF_ERROR|MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED|
                       MF_SOURCE_READERF_NATIVEMEDIATYPECHANGED|MF_SOURCE_READERF_ENDOFSTREAM)) break;
        }
        if(!sample) throw hresult_error(E_FAIL);
        com_ptr<IMFMediaBuffer> buffer;
        check_hresult(sample->ConvertToContiguousBuffer(buffer.put()));
        // Lock2D supplies a top-row address even for bottom-up RGB frames.
        auto two=buffer.try_as<IMF2DBuffer>();
        LONG pitch{};
        BYTE* top{};
        DWORD bytes{};
        if(two) {
            check_hresult(two->Lock2D(&top,&pitch));
        } else {
            pitch=LONG(MFGetAttributeUINT32(actual.get(),MF_MT_DEFAULT_STRIDE,w*4));
            check_hresult(buffer->Lock(&top,nullptr,&bytes));
        }
        const auto step=std::abs(int64_t(pitch));
        const bool valid=top && step>=w*4 && (two || uint64_t(step)*h<=bytes);
        if(valid) {
            if(!two && pitch<0) top+=step*(h-1);
            for(int y=0;y<*height;++y) {
                const auto* row=top+(int64_t(y) * h / (*height)) * pitch;
                auto* dst=out + 4*y*(*width);
                for(int x=0;x<*width;++x) {
                    const auto* p=row+4*(uint64_t(x) * w / (*width));
                    *dst++=p[2]; *dst++=p[1]; *dst++=p[0]; *dst++=255;
                }
            }
        }
        if(two) two->Unlock2D(); else buffer->Unlock();
        if(!valid) throw hresult_invalid_argument();
    }

    void video(const wchar_t* path) {
        try { firstFrame(path); return; }
        catch (const hresult_error&) { /* Try the system composition fallback. */ }
        using namespace winrt::Windows::Media::Editing;
        auto file = StorageFile::GetFileFromPathAsync(path).get();
        auto clip = MediaClip::CreateFromFileAsync(file).get();
        auto video = clip.GetVideoEncodingProperties();
        dimensions(video.Width(),video.Height(),false);
        MediaComposition edit;
        edit.Clips().Append(clip);
        auto time = std::min(clip.OriginalDuration()/10, winrt::Windows::Foundation::TimeSpan{10000000});
        auto thumb = edit.GetThumbnailAsync(time,*width,*height,VideoFramePrecision::NearestKeyFrame).get();
        encoded(thumb);
    }

    void svg(const wchar_t* path) {
        // Direct2D supports static SVG only. It doesn't execute scripts.
        com_ptr<IStream> xml;
        check_hresult(SHCreateStreamOnFileEx(path,STGM_READ | STGM_SHARE_DENY_NONE,0,FALSE,nullptr,xml.put()));
        com_ptr<ID3D11Device> d3;
        check_hresult(D3D11CreateDevice(nullptr,D3D_DRIVER_TYPE_WARP,nullptr,D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            nullptr,0,D3D11_SDK_VERSION,d3.put(),nullptr,nullptr));
        auto dxgi = d3.as<IDXGIDevice>();
        com_ptr<ID2D1Device> d2;
        check_hresult(D2D1CreateDevice(dxgi.get(),nullptr,d2.put()));
        com_ptr<ID2D1DeviceContext> base;
        check_hresult(d2->CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE,base.put()));
        auto context = base.as<ID2D1DeviceContext5>();
        com_ptr<ID2D1SvgDocument> document;
        check_hresult(context->CreateSvgDocument(xml.get(),D2D1::SizeF(float(edge),float(edge)),document.put()));
        com_ptr<ID2D1SvgElement> root;
        document->GetRoot(root.put());
        D2D1_SVG_VIEWBOX view{};
        float w=0,h=0;
        root->GetAttributeValue(L"width",&w);
        root->GetAttributeValue(L"height",&h);
        bool hasBox = root->IsAttributeSpecified(L"viewBox") &&
            SUCCEEDED(root->GetAttributeValue(L"viewBox",D2D1_SVG_ATTRIBUTE_POD_TYPE_VIEWBOX,&view,sizeof(view))) && view.width>0 && view.height>0;
        if (hasBox) {
            w=view.width;
            h=view.height;
        }
        if (!(w>0 && h>0)) w=h=float(edge);
        dimensions(w,h,true);
        if (!hasBox) {
            view={0,0,w,h};
            check_hresult(root->SetAttributeValue(L"viewBox",D2D1_SVG_ATTRIBUTE_POD_TYPE_VIEWBOX,&view,sizeof(view)));
        }
        check_hresult(root->SetAttributeValue(L"width",float(*width)));
        check_hresult(root->SetAttributeValue(L"height",float(*height)));
        check_hresult(document->SetViewportSize(D2D1::SizeF(float(*width),float(*height))));
        auto size = D2D1::SizeU(*width,*height);
        auto fmt = D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM,D2D1_ALPHA_MODE_PREMULTIPLIED);
        com_ptr<ID2D1Bitmap1> bitmap,staging;
        auto props=D2D1::BitmapProperties1(D2D1_BITMAP_OPTIONS_TARGET,fmt);
        check_hresult(context->CreateBitmap(size,nullptr,0,&props,bitmap.put()));
        context->SetTarget(bitmap.get());
        context->BeginDraw();
        context->Clear(D2D1::ColorF(0.f,0.f,0.f,0.f));
        context->DrawSvgDocument(document.get());
        check_hresult(context->EndDraw());
        context->SetTarget(nullptr);
        props.bitmapOptions=D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW;
        check_hresult(context->CreateBitmap(size,nullptr,0,&props,staging.put()));
        check_hresult(staging->CopyFromBitmap(nullptr,bitmap.get(),nullptr));
        D2D1_MAPPED_RECT mapped{};
        check_hresult(staging->Map(D2D1_MAP_OPTIONS_READ,&mapped));
        for (UINT y=0;y<size.height;++y) {
            auto row=mapped.bits+y*mapped.pitch;
            for (UINT x=0;x<size.width;++x) {
                auto p=row+4*x;
                auto dest=out+4*(size.width*y+x);
                for (int c=0;c<3;c++) dest[c]=p[3] ? BYTE(std::min(255,255*p[2-c]/p[3])) : 0;
                dest[3]=p[3];
            }
        }
        staging->Unmap();
    }
};
}

extern "C" int imagei_media(const wchar_t* path, int kind, int edge, int page, BYTE* bytes,
    int* width, int* height, int* count) noexcept {
    try {
        Apartment apartment;
        check_hresult(apartment.hr);
        Image target{bytes,UINT(edge),width,height};
        switch(kind) {
            case 0: target.cached(path); break;
            case 1: target.pdf(path,page,count); break;
            case 2: target.video(path); break;
            case 3: target.svg(path); break;
            default: return 0;
        }
        return 1;
    } catch (...) { return 0; }
}

#include "../../shell/channel.h"

extern "C" int imagei_run_channel(uintptr_t map,uintptr_t request,uintptr_t done,unsigned limit) noexcept {
    return channel_main(map,request,done,limit);
}

namespace {
struct Cancellation {
    HANDLE event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    ~Cancellation(){ if (event) CloseHandle(event); }
};
Cancellation& cancellation(){
    static Cancellation state;
    return state;
}
}

extern "C" void quick_cancel_decode() noexcept {
    if (auto h=cancellation().event) SetEvent(h);
}

extern "C" int imagei_isolated(const wchar_t* path, int edge, int page, int ev,
        BYTE* pixels, int* width, int* height, int* count) noexcept {
    // Only the high-resolution decoder thread accesses this channel. A
    // separate event lets the UI cancel an outstanding decode without a lock.
    static thread_local DecodeChannel worker;
    HANDLE cancel=cancellation().event;
    if (!cancel || !ResetEvent(cancel)) return 0;
    WCHAR exe[32768];
    DWORD size=GetModuleFileNameW(nullptr,exe,32768);
    if (!size || size>=32768) return 0;
    return worker.decode(exe,path,2560,edge,page,ev,pixels,width,height,count,cancel) ? 1 : 0;
}
