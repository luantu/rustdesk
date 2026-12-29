use std::time::Duration;
#[cfg(windows)]
use std::time::Instant;

pub(super) fn display_paces_capture(spf: Duration, refresh_hz: Option<u32>) -> bool {
    // Holding a duplicated frame across vblank can cost an entire refresh. When
    // the display is already within the viewer's cap, AcquireNextFrame can wait.
    matches!(refresh_hz, Some(hz) if hz >= 50 && spf <= Duration::from_secs_f32(1. / hz as f32))
}

#[cfg(windows)]
pub(super) fn report_overrun(
    start: Instant,
    acquired: Option<Instant>,
    sent: Instant,
    spf: Duration,
) {
    let Some(ready) = acquired else { return };
    if ready.elapsed() >= spf {
        hbb_common::throttled_log!(
            Duration::from_secs(10),
            debug,
            "DXGI frame over budget: acquire={}us convert_encode={}us handoff={}us budget={}us",
            (ready - start).as_micros(),
            (sent - ready).as_micros(),
            sent.elapsed().as_micros(),
            spf.as_micros()
        );
    }
}

#[cfg(all(windows, feature = "vram", target_arch = "x86_64"))]
mod qsv {
    use super::super::VIDEO_QOS;
    use scrap::{
        codec::{Encoder, EncoderCfg},
        dxgi::qsv::DesktopFrame,
        vram::{Driver, VRamEncoder, VRamEncoderConfig},
        CodecFormat, TraitCapturer,
    };
    use std::time::Duration;

    pub(in super::super) enum Qsv60<'a> {
        Off,
        Pending(&'a VRamEncoderConfig, DesktopFrame),
        Active(DesktopFrame),
    }

    impl<'a> Qsv60<'a> {
        pub(in super::super) fn new(
            c: &mut dyn TraitCapturer,
            cfg: &'a EncoderCfg,
            codec: CodecFormat,
        ) -> Self {
            if let EncoderCfg::VRAM(config) = cfg {
                if codec == CodecFormat::H264
                    && config.feature.vendor == Driver::MFX
                    && config.keyframe_interval.is_none()
                    && (config.width, config.height) == (3840, 2160)
                    && c.dxgi_refresh_hz() == Some(60)
                {
                    if let Some(frame) = c.qsv_frame() {
                        return Self::Pending(config, frame);
                    }
                }
            }
            Self::Off
        }

        pub(in super::super) fn on_frame(
            &mut self,
            encoder: &mut Encoder,
            spf: Duration,
        ) -> Option<impl Drop> {
            // The viewer requests 60 after the first frames. Keep the working
            // encoder until the new one opens, and never switch on a repeat.
            if let Self::Pending(config, frame) = self {
                if spf > Duration::from_secs_f32(1. / 60.)
                    || !VIDEO_QOS.lock().unwrap().allow_4k60()
                {
                    return None;
                }
                match VRamEncoder::new_qsv_60(config) {
                    Ok(fast) => {
                        encoder.codec = Box::new(fast);
                        VIDEO_QOS.lock().unwrap().store_bitrate(encoder.bitrate());
                        *self = Self::Active(frame.clone());
                    }
                    Err(err) => {
                        hbb_common::throttled_log!(
                            Duration::from_secs(30),
                            warn,
                            "Keeping the original desktop encoder: {err}"
                        );
                        *self = Self::Off;
                    }
                }
            }
            match self {
                Self::Active(frame) => Some(frame.release_on_submit()),
                _ => None,
            }
        }
    }
}

#[cfg(all(windows, feature = "vram", target_arch = "x86_64"))]
pub(super) use qsv::Qsv60;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_60_hz_desktop_can_rearm_before_the_next_refresh() {
        let spf = Duration::from_secs_f32(1. / 60.);
        assert!(display_paces_capture(spf, Some(60)));
        assert!(!display_paces_capture(spf, Some(120)));
        assert!(!display_paces_capture(spf, None));
        assert!(!display_paces_capture(spf * 2, Some(60)));
    }
}
