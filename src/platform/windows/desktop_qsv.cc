#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <d3d10.h>
#include <d3d11_4.h>
#include <wrl/client.h>
#include <new>
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/hwcontext_d3d11va.h>
#include <libavutil/hwcontext_qsv.h>
#include <libavutil/opt.h>
}

using Microsoft::WRL::ComPtr;

namespace {
constexpr int width = 3840;
constexpr int height = 2160;
#define CHECK_HR(expr) do { if (FAILED(expr)) return false; } while (0)

// The capture device writes through the shared view. QSV owns the NV12 frame.
struct Surface {
    AVFrame *frame = av_frame_alloc();
    ComPtr<ID3D11Texture2D> shared;
    ComPtr<ID3D11VideoProcessorOutputView> output;
    UINT64 value = 0;

    ~Surface() { av_frame_free(&frame); }

    bool open(AVCodecContext *codec, ID3D11Device *capture,
              ID3D11VideoDevice *video, ID3D11VideoProcessorEnumerator *formats) {
        if (!frame || av_hwframe_get_buffer(codec->hw_frames_ctx, frame, 0) < 0)
            return false;
        frame->color_range = codec->color_range;
        frame->color_primaries = codec->color_primaries;
        frame->color_trc = codec->color_trc;
        frame->colorspace = codec->colorspace;
        AVFrame *view = av_frame_alloc();
        if (!view)
            return false;
        view->format = AV_PIX_FMT_D3D11;
        ComPtr<IDXGIResource> resource;
        if (av_hwframe_map(view, frame, AV_HWFRAME_MAP_WRITE | AV_HWFRAME_MAP_OVERWRITE) >= 0 &&
            view->data[0] && !view->data[1])
            reinterpret_cast<ID3D11Texture2D *>(view->data[0])->QueryInterface(IID_PPV_ARGS(&resource));
        av_frame_free(&view);
        if (!resource)
            return false;
        HANDLE handle = nullptr;
        CHECK_HR(resource->GetSharedHandle(&handle));
        CHECK_HR(capture->OpenSharedResource(handle, IID_PPV_ARGS(&shared)));
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC desc = {};
        desc.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
        CHECK_HR(video->CreateVideoProcessorOutputView(shared.Get(), formats, &desc, &output));
        return true;
    }
};

struct DesktopEncoder {
    ComPtr<ID3D11DeviceContext4> writer, reader;
    ComPtr<ID3D11Fence> written, readable;
    ComPtr<ID3D11VideoDevice> video;
    ComPtr<ID3D11VideoContext1> context;
    ComPtr<ID3D11VideoProcessorEnumerator> formats;
    ComPtr<ID3D11VideoProcessor> processor;
    AVCodecContext *codec = nullptr;
    AVPacket *packet = av_packet_alloc();
    Surface surfaces[2];
    PTP_WORK work = nullptr;
    UINT64 sequence = 0;
    unsigned current = 0;
    bool ready = false, submitted = false;
    int result = 0;

    ~DesktopEncoder() {
        if (work) {
            WaitForThreadpoolWorkCallbacks(work, TRUE);
            CloseThreadpoolWork(work);
        }
        av_packet_free(&packet);
        avcodec_free_context(&codec);
    }

    bool devices(ID3D11Device *capture, AVD3D11VADeviceContext *hw) {
        ComPtr<IDXGIDevice> dxgi;
        ComPtr<IDXGIAdapter> adapter;
        CHECK_HR(capture->QueryInterface(IID_PPV_ARGS(&dxgi)));
        CHECK_HR(dxgi->GetAdapter(&adapter));
        CHECK_HR(D3D11CreateDevice(adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr,
                                  D3D11_CREATE_DEVICE_VIDEO_SUPPORT, nullptr, 0, D3D11_SDK_VERSION,
                                  &hw->device, nullptr, &hw->device_context));
        ComPtr<ID3D10Multithread> multithread;
        CHECK_HR(hw->device->QueryInterface(IID_PPV_ARGS(&multithread)));
        multithread->SetMultithreadProtected(TRUE);
        ComPtr<ID3D11Device5> producer, consumer;
        CHECK_HR(capture->QueryInterface(IID_PPV_ARGS(&producer)));
        CHECK_HR(hw->device->QueryInterface(IID_PPV_ARGS(&consumer)));
        ComPtr<ID3D11DeviceContext> immediate;
        capture->GetImmediateContext(&immediate);
        CHECK_HR(immediate.As(&writer));
        CHECK_HR(hw->device_context->QueryInterface(IID_PPV_ARGS(&reader)));
        CHECK_HR(producer->CreateFence(0, D3D11_FENCE_FLAG_SHARED, IID_PPV_ARGS(&written)));
        HANDLE handle = nullptr;
        CHECK_HR(written->CreateSharedHandle(nullptr, GENERIC_ALL, nullptr, &handle));
        HRESULT hr = consumer->OpenSharedFence(handle, IID_PPV_ARGS(&readable));
        CloseHandle(handle);
        CHECK_HR(hr);
        CHECK_HR(capture->QueryInterface(IID_PPV_ARGS(&video)));
        CHECK_HR(writer.As(&context));
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC desc = {};
        desc.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
        desc.InputWidth = desc.OutputWidth = width;
        desc.InputHeight = desc.OutputHeight = height;
        desc.InputFrameRate = desc.OutputFrameRate = {60, 1};
        CHECK_HR(video->CreateVideoProcessorEnumerator(&desc, &formats));
        CHECK_HR(video->CreateVideoProcessor(formats.Get(), 0, &processor));
        auto p = processor.Get();
        context->VideoProcessorSetStreamAutoProcessingMode(p, 0, FALSE);
        context->VideoProcessorSetStreamFrameFormat(p, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        context->VideoProcessorSetStreamColorSpace1(p, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        context->VideoProcessorSetOutputColorSpace1(p, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601);
        RECT rect = {0, 0, width, height};
        context->VideoProcessorSetStreamSourceRect(p, 0, TRUE, &rect);
        context->VideoProcessorSetStreamDestRect(p, 0, TRUE, &rect);
        return true;
    }

    bool open(ID3D11Device *capture, unsigned kbps) {
        const AVCodec *av = avcodec_find_encoder_by_name("h264_qsv");
        if (!capture || !av || !packet || !(codec = avcodec_alloc_context3(av)))
            return false;
        AVBufferRef *device = av_hwdevice_ctx_alloc(AV_HWDEVICE_TYPE_D3D11VA);
        if (!device)
            return false;
        auto ctx = reinterpret_cast<AVHWDeviceContext *>(device->data);
        bool ok = devices(capture, static_cast<AVD3D11VADeviceContext *>(ctx->hwctx)) &&
                  av_hwdevice_ctx_init(device) >= 0 &&
                  av_hwdevice_ctx_create_derived(&codec->hw_device_ctx, AV_HWDEVICE_TYPE_QSV, device, 0) >= 0;
        av_buffer_unref(&device);
        if (!ok || !(codec->hw_frames_ctx = av_hwframe_ctx_alloc(codec->hw_device_ctx)))
            return false;
        auto pool = reinterpret_cast<AVHWFramesContext *>(codec->hw_frames_ctx->data);
        pool->format = codec->pix_fmt = AV_PIX_FMT_QSV;
        pool->sw_format = codec->sw_pix_fmt = AV_PIX_FMT_NV12;
        pool->width = codec->width = width;
        pool->height = codec->height = height;
        auto qsv = static_cast<AVQSVFramesContext *>(pool->hwctx);
        qsv->frame_type = MFX_MEMTYPE_VIDEO_MEMORY_PROCESSOR_TARGET | MFX_MEMTYPE_SHARED_RESOURCE;
        if (av_hwframe_ctx_init(codec->hw_frames_ctx) < 0)
            return false;
        codec->framerate = {60, 1};
        codec->time_base = {1, 1000};
        codec->max_b_frames = 0;
        codec->gop_size = 65535;
        codec->profile = AV_PROFILE_H264_HIGH;
        codec->flags |= AV_CODEC_FLAG_LOW_DELAY;
        codec->slices = codec->thread_count = 1;
        codec->color_range = AVCOL_RANGE_MPEG;
        codec->color_primaries = AVCOL_PRI_SMPTE170M;
        codec->color_trc = AVCOL_TRC_SMPTE170M;
        codec->colorspace = AVCOL_SPC_SMPTE170M;
        codec->rc_max_rate = kbps * 1000LL;
        codec->bit_rate = codec->rc_max_rate - 1;
        if (av_opt_set(codec->priv_data, "async_depth", "1", 0) < 0 ||
            av_opt_set(codec->priv_data, "low_power", "1", 0) < 0 ||
            av_opt_set(codec->priv_data, "preset", "veryfast", 0) < 0 ||
            avcodec_open2(codec, av, nullptr) < 0)
            return false;
        for (auto &s : surfaces)
            if (!s.open(codec, capture, video.Get(), formats.Get()))
                return false;
        work = CreateThreadpoolWork(encode, this, nullptr);
        return work != nullptr;
    }

    // The worker can read only the current slot. A second frame must wait until
    // the caller consumes the packet and advances the slot.
    bool prepare(ID3D11Texture2D *texture) {
        if (!texture || ready)
            return false;
        ComPtr<ID3D11VideoProcessorInputView> input;
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC desc = {};
        desc.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
        CHECK_HR(video->CreateVideoProcessorInputView(texture, formats.Get(), &desc, &input));
        D3D11_VIDEO_PROCESSOR_STREAM stream = {};
        stream.Enable = TRUE;
        stream.pInputSurface = input.Get();
        auto &next = surfaces[current ^ 1];
        CHECK_HR(context->VideoProcessorBlt(processor.Get(), next.output.Get(), 0, 1, &stream));
        next.value = ++sequence;
        CHECK_HR(writer->Signal(written.Get(), next.value));
        writer->Flush();
        ready = true;
        return true;
    }

    static void CALLBACK encode(PTP_CALLBACK_INSTANCE, void *opaque, PTP_WORK) {
        auto self = static_cast<DesktopEncoder *>(opaque);
        auto &s = self->surfaces[self->current];
        // Flush alone does not order accesses across the two D3D11 devices.
        self->result = self->reader->Wait(self->readable.Get(), s.value);
        if (FAILED(self->result))
            return;
        self->result = avcodec_send_frame(self->codec, s.frame);
        if (self->result >= 0)
            self->result = avcodec_receive_packet(self->codec, self->packet);
    }
};
}

extern "C" DesktopEncoder *rd_qsv_open(ID3D11Device *device, unsigned kbps) {
    auto self = new (std::nothrow) DesktopEncoder;
    if (self && !self->open(device, kbps)) {
        delete self;
        return nullptr;
    }
    return self;
}

extern "C" void rd_qsv_close(DesktopEncoder *self) {
    delete self;
}

extern "C" int rd_qsv_prepare(DesktopEncoder *self, ID3D11Texture2D *texture) {
    return self->prepare(texture);
}

extern "C" void *rd_qsv_submit(DesktopEncoder *self, int64_t pts) {
    if (!self->ready || self->submitted)
        return nullptr;
    self->current ^= 1;
    auto &s = self->surfaces[self->current];
    s.frame->pts = pts;
    self->ready = false;
    self->submitted = true;
    SubmitThreadpoolWork(self->work);
    return s.shared.Get();
}

extern "C" int rd_qsv_receive(DesktopEncoder *self, void *texture, int64_t pts,
                               const uint8_t **bytes, int *key) {
    auto &s = self->surfaces[self->current];
    if (self->submitted) {
        WaitForThreadpoolWorkCallbacks(self->work, FALSE);
        self->submitted = false;
        if (texture != s.shared.Get())
            return AVERROR(EINVAL);
    } else if (!texture) {
        if (!s.value)
            return 0;
        s.frame->pts = pts;
        DesktopEncoder::encode(nullptr, self, nullptr);
    } else {
        return AVERROR(EINVAL);
    }
    if (self->result < 0)
        return self->result;
    if (!self->packet->data || self->packet->pts != pts)
        return AVERROR_INVALIDDATA;
    *bytes = self->packet->data;
    *key = self->packet->flags & AV_PKT_FLAG_KEY;
    return self->packet->size;
}

extern "C" void rd_qsv_bitrate(DesktopEncoder *self, unsigned kbps) {
    self->codec->rc_max_rate = self->codec->bit_rate = kbps * 1000LL;
}
