// Optional system H.264 transform, for supported picture essences in
// containers for which Windows provides no source reader. No temporary file.
#define NOMINMAX
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <mfapi.h>
#include <mferror.h>
#include <mfidl.h>
#include <wmcodecdsp.h>
#include <wrl/client.h>
#include <algorithm>
#include <cstdint>
#pragma comment(lib, "mfuuid.lib")

namespace {
using Microsoft::WRL::ComPtr;
struct Runtime {
    HMODULE library = LoadLibraryExW(L"mfplat.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
    template<class T> T lookup(const char* name) {
        return library ? reinterpret_cast<T>(GetProcAddress(library, name)) : nullptr;
    }
    decltype(&MFStartup) start = lookup<decltype(start)>("MFStartup");
    decltype(&MFShutdown) stop = lookup<decltype(stop)>("MFShutdown");
    decltype(&MFCreateMediaType) type = lookup<decltype(type)>("MFCreateMediaType");
    decltype(&MFCreateMemoryBuffer) buffer = lookup<decltype(buffer)>("MFCreateMemoryBuffer");
    decltype(&MFCreateSample) sample = lookup<decltype(sample)>("MFCreateSample");
    bool ready = start && stop && type && buffer && sample && SUCCEEDED(start(MF_VERSION, MFSTARTUP_FULL));
    ~Runtime() {
        if (ready) stop();
        if (library) FreeLibrary(library);
    }
};
struct Apartment {
    HRESULT code = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    ~Apartment() { if (SUCCEEDED(code)) CoUninitialize(); }
};

void check(HRESULT hr) { if (FAILED(hr)) throw hr; }
ComPtr<IMFSample> allocate(Runtime& rt, DWORD len, const BYTE* bytes = nullptr) {
    ComPtr<IMFSample> sample;
    ComPtr<IMFMediaBuffer> buffer;
    check(rt.sample(&sample));
    check(rt.buffer(len, &buffer));
    if (bytes) {
        BYTE* data{};
        check(buffer->Lock(&data, nullptr, nullptr));
        memcpy(data, bytes, len);
        check(buffer->Unlock());
        check(buffer->SetCurrentLength(len));
        check(sample->SetSampleTime(0));
        check(sample->SetSampleDuration(333333));
        check(sample->SetUINT32(MFSampleExtension_CleanPoint, TRUE));
    }
    check(sample->AddBuffer(buffer.Get()));
    return sample;
}
struct Geometry {
    UINT w{}, h{}, pitch{}, rows{};
    bool hd{}, full{};
    void configure(IMFTransform* decoder) {
        for (DWORD i=0; i<16; ++i) {
            ComPtr<IMFMediaType> type;
            check(decoder->GetOutputAvailableType(0, i, &type));
            GUID format{};
            check(type->GetGUID(MF_MT_SUBTYPE, &format));
            if (format != MFVideoFormat_NV12) continue;
            check(MFGetAttributeSize(type.Get(), MF_MT_FRAME_SIZE, &w, &h));
            if (!w || !h || (w|h)&1 || uint64_t(w)*h > 16u*1024*1024) throw E_FAIL;
            pitch = MFGetAttributeUINT32(type.Get(), MF_MT_DEFAULT_STRIDE, w);
            rows = h;
            if (pitch<w || pitch>65536) throw E_FAIL;
            MFVideoArea view{};
            if (SUCCEEDED(type->GetBlob(MF_MT_MINIMUM_DISPLAY_APERTURE, reinterpret_cast<BYTE*>(&view), sizeof(view), nullptr))
                && !view.OffsetX.value && !view.OffsetY.value && view.Area.cx>0 && view.Area.cy>0
                && UINT(view.Area.cx)<=w && UINT(view.Area.cy)<=h) {
                w=UINT(view.Area.cx);
                h=UINT(view.Area.cy);
            }
            hd = MFGetAttributeUINT32(type.Get(), MF_MT_YUV_MATRIX, h>=720 ? 1 : 2)==MFVideoTransferMatrix_BT709;
            full = MFGetAttributeUINT32(type.Get(), MF_MT_VIDEO_NOMINAL_RANGE, 0)==MFNominalRange_0_255;
            check(decoder->SetOutputType(0, type.Get(), 0));
            return;
        }
        throw E_FAIL;
    }

    bool render(IMFSample* sample, UINT edge, BYTE* dst, UINT& tw, UINT& th) const {
        ComPtr<IMFMediaBuffer> buffer;
        check(sample->ConvertToContiguousBuffer(&buffer));
        BYTE* data{};
        DWORD bytes{};
        check(buffer->Lock(&data, nullptr, &bytes));
        bool ok = data && uint64_t(pitch)*rows*3/2 <= bytes;
        if (ok) {
            const auto source = std::max(w,h), side = std::min(edge, source);
            tw=std::max(1u, (w*side+source/2)/source);
            th=std::max(1u, (h*side+source/2)/source);
            const auto clamp=[](int x){return BYTE(std::clamp((x+128)>>8,0,255));};
            for(UINT y=0;y<th;++y) {
                UINT sy=y*h/th;
                const auto luma = data+size_t(sy)*pitch;
                const auto uv = data+(rows+size_t(sy)/2)*pitch;
                for(UINT x=0;x<tw;++x) {
                    UINT sx=x*w/tw;
                    int c=full ? luma[sx]*256 : (luma[sx]-16)*298;
                    int u=uv[sx&~1u]-128, v=uv[sx|1u]-128;
                    if (full) { u=u*224/255; v=v*224/255; }
                    *dst++=clamp(c+(hd?459:409)*v);
                    *dst++=clamp(c-(hd?55:100)*u-(hd?136:208)*v);
                    *dst++=clamp(c+(hd?541:516)*u);
                    *dst++=255;
                }
            }
        }
        buffer->Unlock();
        return ok;
    }
};
}

extern "C" int imagei_keyframe(const BYTE* packet, UINT len, UINT edge, BYTE* rgba, UINT* w, UINT* h) noexcept {
    if (!packet || !len || len>(8u<<20) || !edge || edge>2560 || !rgba || !w || !h) return 0;
    try {
        Apartment apt;
        check(apt.code);
        static Runtime rt;
        if (!rt.ready) return 0;
        ComPtr<IMFTransform> decoder;
        check(CoCreateInstance(__uuidof(CMSH264DecoderMFT), nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&decoder)));
        ComPtr<IMFMediaType> input;
        check(rt.type(&input));
        check(input->SetGUID(MF_MT_MAJOR_TYPE, MFMediaType_Video));
        check(input->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_H264));
        check(decoder->SetInputType(0, input.Get(), 0));

        Geometry size;
        size.configure(decoder.Get());
        check(decoder->ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,0));
        check(decoder->ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM,0));
        auto sample = allocate(rt,len,packet);
        check(decoder->ProcessInput(0,sample.Get(),0));
        check(decoder->ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM,0));
        check(decoder->ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN,0));
        for (int attempt=0; attempt<3; ++attempt) {
            MFT_OUTPUT_STREAM_INFO info{};
            check(decoder->GetOutputStreamInfo(0,&info));
            MFT_OUTPUT_DATA_BUFFER output{};
            ComPtr<IMFSample> frame;
            if (!(info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES)) {
                if (!info.cbSize || info.cbSize>(64u<<20)) return 0;
                frame=allocate(rt, info.cbSize);
                output.pSample=frame.Get();
            }
            DWORD flags{};
            auto hr=decoder->ProcessOutput(0,1,&output,&flags);
            if(output.pEvents) output.pEvents->Release();
            if(!frame) frame.Attach(output.pSample);
            if(hr==MF_E_TRANSFORM_STREAM_CHANGE) {
                size.configure(decoder.Get());
                continue;
            }
            check(hr);
            return frame && size.render(frame.Get(),edge,rgba,*w,*h);
        }
    } catch (...) {}
    return 0;
}
