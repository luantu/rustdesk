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
            "DXGI frame over budget: capture_prepare={}us encode_enqueue={}us handoff={}us budget={}us",
            (ready - start).as_micros(),
            (sent - ready).as_micros(),
            sent.elapsed().as_micros(),
            spf.as_micros()
        );
    }
}

#[cfg(all(windows, feature = "vram", target_arch = "x86_64"))]
mod qsv;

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
