use super::super::VIDEO_QOS;
use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames, VideoFrame};
use hbb_common::{
    anyhow::{anyhow, bail},
    bytes::Bytes,
    ResultType,
};
use scrap::{
    codec::{Encoder, EncoderApi, EncoderCfg, BR_BALANCED, BR_BEST},
    hwcodec::{HwCodecConfig, HwRamEncoder},
    vram::Driver,
    CodecFormat, EncodeInput, EncodeYuvFormat, Frame, Pixfmt, TraitCapturer,
};
use std::{
    ffi::c_void,
    io,
    ptr::{self, NonNull},
    rc::Rc,
    time::Duration,
};

extern "C" {
    fn rd_qsv_open(device: *mut c_void, kbps: u32) -> *mut c_void;
    fn rd_qsv_close(session: *mut c_void);
    fn rd_qsv_prepare(session: *mut c_void, texture: *mut c_void) -> i32;
    fn rd_qsv_submit(session: *mut c_void, pts: i64) -> *mut c_void;
    fn rd_qsv_receive(
        session: *mut c_void,
        texture: *mut c_void,
        pts: i64,
        bytes: *mut *const u8,
        key: *mut i32,
    ) -> i32;
    fn rd_qsv_bitrate(session: *mut c_void, kbps: u32);
}

struct Session(NonNull<c_void>);

impl Drop for Session {
    fn drop(&mut self) {
        // Also joins outstanding work if a display switch interrupted encoding.
        unsafe { rd_qsv_close(self.0.as_ptr()) };
    }
}

impl Session {
    fn prepare(&self, c: &mut dyn TraitCapturer, timeout: Duration) -> io::Result<()> {
        c.qsv_frame()
            .ok_or(io::ErrorKind::Unsupported)?
            .prepare(timeout, |texture| {
                if unsafe { rd_qsv_prepare(self.0.as_ptr(), texture) } == 0 {
                    return Err(io::Error::other("QSV desktop conversion failed"));
                }
                Ok(())
            })
    }
}

pub(in super::super) struct Qsv60<'a> {
    pending: Option<&'a EncoderCfg>,
    active: Option<Rc<Session>>,
}

impl<'a> Qsv60<'a> {
    pub(in super::super) fn new(
        c: &mut dyn TraitCapturer,
        cfg: &'a EncoderCfg,
        codec: CodecFormat,
    ) -> Self {
        let eligible = matches!(cfg, EncoderCfg::VRAM(config)
            if codec == CodecFormat::H264
                && config.feature.vendor == Driver::MFX
                && config.feature.driver == Driver::FFMPEG
                && config.keyframe_interval.is_none()
                && (config.width, config.height) == (3840, 2160)
                && c.dxgi_refresh_hz() == Some(60)
                && c.qsv_frame().is_some());
        Self {
            pending: eligible.then_some(cfg),
            active: None,
        }
    }

    pub(in super::super) fn frame<'c>(
        &mut self,
        c: &'c mut dyn TraitCapturer,
        encoder: &mut Encoder,
        spf: Duration,
        ms: i64,
    ) -> io::Result<Frame<'c>> {
        let full_rate = spf <= Duration::from_secs_f32(1. / 60.);
        // The viewer can raise its cap after playback starts. Keep the original
        // encoder until both the viewer and the second device are ready.
        if self.pending.is_some() && full_rate && VIDEO_QOS.lock().unwrap().allow_4k60() {
            if let Some(cfg) = self.pending.take() {
                match QsvEncoder::new(cfg.clone(), false) {
                    Ok(fast) => {
                        self.active = Some(Rc::clone(&fast.session));
                        encoder.codec = Box::new(fast);
                        VIDEO_QOS.lock().unwrap().store_bitrate(encoder.bitrate());
                    }
                    Err(err) => hbb_common::throttled_log!(
                        Duration::from_secs(30),
                        warn,
                        "Keeping the original desktop encoder: {err}"
                    ),
                }
            }
        }
        let Some(pipe) = &self.active else {
            return c.frame(spf);
        };
        let submit = || unsafe { rd_qsv_submit(pipe.0.as_ptr(), ms) };
        let mut texture = submit();
        if texture.is_null() {
            pipe.prepare(c, spf)?;
            texture = submit();
            if texture.is_null() {
                return Err(io::Error::other("QSV desktop submission failed"));
            }
        }
        // Overlap at most one conversion with the current encode. A quiet
        // desktop must still deliver the last change, even on a timeout.
        if full_rate {
            if let Err(err) = pipe.prepare(c, Duration::from_millis(5)) {
                if err.kind() != io::ErrorKind::WouldBlock {
                    hbb_common::throttled_log!(
                        Duration::from_secs(10),
                        warn,
                        "DXGI next frame unavailable: {err}"
                    );
                }
            }
        }
        Ok(Frame::Texture((texture, 0)))
    }
}

struct QsvEncoder {
    session: Rc<Session>,
    bitrate: u32,
}

fn bitrate(ratio: f32) -> u32 {
    let base = HwRamEncoder::calc_bitrate(3840, 2160, ratio, true);
    // Budget for twice as many frames and a faster preset. Fade out the
    // extra bandwidth as congestion control lowers the quality ratio.
    let fraction = ((ratio - BR_BALANCED) / (BR_BEST - BR_BALANCED)).clamp(0., 1.);
    (base as f32 * (1. + 2. * fraction)) as u32
}

impl EncoderApi for QsvEncoder {
    fn new(cfg: EncoderCfg, _i444: bool) -> ResultType<Self> {
        let EncoderCfg::VRAM(config) = cfg else {
            bail!("QSV requires a capture device");
        };
        let bitrate = bitrate(BR_BEST);
        let ptr = unsafe { rd_qsv_open(config.device.device, bitrate) };
        let context = NonNull::new(ptr).ok_or_else(|| anyhow!("QSV 4K60 unavailable"))?;
        Ok(Self {
            session: Rc::new(Session(context)),
            bitrate,
        })
    }

    fn encode_to_message(&mut self, frame: EncodeInput, ms: i64) -> ResultType<VideoFrame> {
        let texture = match frame {
            EncodeInput::Texture((ptr, 0)) if !ptr.is_null() => ptr,
            EncodeInput::Repeat => ptr::null_mut(),
            _ => bail!("Invalid QSV desktop frame"),
        };
        let mut bytes = ptr::null();
        let mut key = 0;
        let len =
            unsafe { rd_qsv_receive(self.session.0.as_ptr(), texture, ms, &mut bytes, &mut key) };
        let mut vf = VideoFrame::new();
        if texture.is_null() && len == 0 {
            return Ok(vf);
        }
        if len <= 0 || bytes.is_null() {
            bail!("QSV desktop encode failed: {len}");
        }
        // The worker reuses its packet at the next submission.
        let data =
            Bytes::copy_from_slice(unsafe { std::slice::from_raw_parts(bytes, len as usize) });
        vf.set_h264s(EncodedVideoFrames {
            frames: vec![EncodedVideoFrame {
                data,
                key: key != 0,
                pts: ms,
                ..Default::default()
            }],
            ..Default::default()
        });
        Ok(vf)
    }

    fn yuvfmt(&self) -> EncodeYuvFormat {
        EncodeYuvFormat {
            pixfmt: Pixfmt::BGRA,
            w: 3840,
            h: 2160,
            stride: Vec::new(),
            u: 0,
            v: 0,
        }
    }

    fn input_texture(&self) -> bool {
        true
    }

    fn set_quality(&mut self, ratio: f32) -> ResultType<()> {
        let next = bitrate(ratio);
        if next > 0 && next != self.bitrate {
            unsafe { rd_qsv_bitrate(self.session.0.as_ptr(), next) };
            self.bitrate = next;
        }
        Ok(())
    }

    fn bitrate(&self) -> u32 {
        self.bitrate
    }

    fn support_changing_quality(&self) -> bool {
        true
    }

    fn latency_free(&self) -> bool {
        true
    }

    fn is_hardware(&self) -> bool {
        true
    }

    fn disable(&self) {
        HwCodecConfig::clear(true, true);
    }
}
