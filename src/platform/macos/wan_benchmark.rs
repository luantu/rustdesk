use crate::{client::Interface, flutter::FlutterSession, input};
use hbb_common::{dlopen::symbor::Library, log};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{c_char, CString},
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

const CONFIG_VAR: &str = "RUSTDESK_WAN_BENCHMARK";

#[derive(Deserialize)]
struct Configuration {
    peer: String,
    codec: Option<String>,
    relay: Option<bool>,
    fps: Option<i32>,
    challenge: u32,
    seconds: u32,
    output: PathBuf,
    #[serde(default)]
    window: bool,
}

fn configuration() -> Option<&'static Configuration> {
    static CONFIG: OnceLock<Option<Configuration>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let path = PathBuf::from(std::env::var_os(CONFIG_VAR)?);
            let config: Configuration = match std::fs::read(&path)
                .map_err(hbb_common::anyhow::Error::from)
                .and_then(|data| serde_json::from_slice(&data).map_err(Into::into))
            {
                Ok(config) => config,
                Err(err) => {
                    log::warn!("WAN benchmark request could not be read: {err}");
                    return None;
                }
            };
            if !path.is_absolute()
                || config.output.parent() != path.parent()
                || !(5..=120).contains(&config.seconds)
                || !(1..1 << 20).contains(&config.challenge)
                || !matches!(config.codec.as_deref(), None | Some("h264" | "h265"))
                || config.fps.is_some_and(|fps| !(5..=60).contains(&fps))
            {
                log::warn!("WAN benchmark request is invalid");
                return None;
            }
            Some(config)
        })
        .as_ref()
}

static SESSION: Mutex<Option<FlutterSession>> = Mutex::new(None);
static OBSERVER: OnceLock<Library> = OnceLock::new();
static FRAMES: Mutex<Option<FrameMeasurement>> = Mutex::new(None);

type Start = unsafe extern "C" fn(*const c_char, u32, u32, extern "C" fn() -> bool);

pub(crate) fn codec(peer: &str) -> Option<&'static str> {
    let config = configuration()?;
    if config.peer == peer {
        config.codec.as_deref()
    } else {
        None
    }
}

pub(crate) fn relay(peer: &str) -> Option<bool> {
    let config = configuration()?;
    if config.peer == peer {
        config.relay
    } else {
        None
    }
}

pub(crate) fn attach(session: FlutterSession) {
    let Some(config) = configuration() else {
        return;
    };
    let Ok(login) = session.lc.read() else { return };
    if login.get_id() != config.peer {
        return;
    }
    drop(login);
    if !session.is_default() {
        return;
    }
    let Ok(mut active) = SESSION.lock() else {
        return;
    };
    if active.is_some() {
        return;
    }
    if let Some(parent) = config.output.parent() {
        if let Err(err) = std::fs::write(
            parent.join("rustdesk-test.pid"),
            std::process::id().to_string(),
        ) {
            log::warn!("WAN benchmark process marker could not be written: {err}");
        }
    }
    if !config.window {
        *active = Some(session);
        drop(active);
        if let Ok(mut frames) = FRAMES.lock() {
            *frames = Some(FrameMeasurement::new());
        }
        std::thread::spawn(move || measure_frames(config));
        return;
    }
    let Some(path) = std::env::current_exe().ok().and_then(|exe| {
        exe.parent()?
            .parent()
            .map(|p| p.join("Frameworks/libRustDeskWANBenchmark.dylib"))
    }) else {
        log::warn!("WAN benchmark application path unavailable");
        return;
    };
    let library = match Library::open(&path) {
        Ok(library) => library,
        Err(err) => {
            log::warn!("WAN benchmark observer could not load: {err}");
            return;
        }
    };
    if OBSERVER.set(library).is_err() {
        return;
    }
    let Some(library) = OBSERVER.get() else {
        return;
    };
    let start = match unsafe { library.symbol::<Start>("rustdesk_wan_benchmark_start") } {
        Ok(start) => start,
        Err(err) => {
            log::warn!("WAN benchmark observer entry point unavailable: {err}");
            return;
        }
    };
    let Ok(output) = CString::new(config.output.as_os_str().as_encoded_bytes()) else {
        return;
    };
    *active = Some(session);
    drop(active);
    unsafe { start(output.as_ptr(), config.challenge, config.seconds, click) };
}

extern "C" fn click() -> bool {
    let Ok(active) = SESSION.lock() else {
        return false;
    };
    let Some(session) = active.as_ref() else {
        return false;
    };
    if !session
        .connection_round_state
        .lock()
        .map_or(false, |state| state.is_connected())
        || !session
            .server_keyboard_enabled
            .read()
            .is_ok_and(|enabled| *enabled)
        || session.get_toggle_option("view-only".to_owned())
    {
        return false;
    }
    let Some((x, y)) = session.lc.read().ok().and_then(|login| {
        let info = login.peer_info.as_ref()?;
        let display = info.displays.iter().find(|d| d.x == 0 && d.y == 0)?;
        Some((display.width / 2, display.height / 2))
    }) else {
        return false;
    };
    let left = input::MOUSE_BUTTON_LEFT << 3;
    session.send_mouse(0, x, y, false, false, false, false);
    session.send_mouse(
        left | input::MOUSE_TYPE_DOWN,
        x,
        y,
        false,
        false,
        false,
        false,
    );
    session.send_mouse(
        left | input::MOUSE_TYPE_UP,
        x,
        y,
        false,
        false,
        false,
        false,
    );
    true
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct ResultData {
    scene_found: bool,
    effective_seconds: f64,
    frames_presented: u32,
    freeze_gaps_ms: Vec<f64>,
    click_samples_ms: Vec<f64>,
    clicks_sent: u32,
    click_timeouts: u32,
    input_blocked: u32,
    stream_error_code: String,
    measurement_point: &'static str,
    width: usize,
    height: usize,
    direct: Option<bool>,
    marker_contrast: f64,
}

struct FrameMeasurement {
    first_seen: Option<Instant>,
    started: Option<Instant>,
    last_change: Option<Instant>,
    last_click: Option<Instant>,
    pending: Option<(Instant, u8)>,
    latest: Option<(u16, u8)>,
    stop_clicks: bool,
    contrast_sum: f64,
    result: ResultData,
}

impl FrameMeasurement {
    fn new() -> Self {
        Self {
            first_seen: None,
            started: None,
            last_change: None,
            last_click: None,
            pending: None,
            latest: None,
            stop_clicks: false,
            contrast_sum: 0.0,
            result: ResultData {
                measurement_point: "client_texture_handoff",
                ..Default::default()
            },
        }
    }
}

pub(crate) fn observe(image: &scrap::ImageRgb) {
    let Some(config) = configuration() else {
        return;
    };
    if config.window {
        return;
    }
    let Ok(mut frames) = FRAMES.try_lock() else {
        return;
    };
    let Some(frames) = frames.as_mut() else {
        return;
    };
    let Some((frame, click, contrast)) = read_marker(image, config.challenge) else {
        return;
    };
    let now = Instant::now();
    let first = *frames.first_seen.get_or_insert(now);
    if now.duration_since(first) < Duration::from_secs(3) {
        frames.latest = Some((frame, click));
        return;
    }
    frames.started.get_or_insert(now);
    frames.result.scene_found = true;
    frames.result.width = image.w;
    frames.result.height = image.h;
    if frames.latest.is_none_or(|(previous, _)| previous != frame) {
        if let Some(last) = frames.last_change {
            let gap = (now - last).as_secs_f64() * 1000.0;
            if gap > 200.0 {
                frames.result.freeze_gaps_ms.push(gap);
            }
        }
        frames.last_change = Some(now);
        frames.result.frames_presented += 1;
        frames.contrast_sum += contrast;
    }
    if let Some((sent, expected)) = frames.pending {
        if click == expected {
            frames
                .result
                .click_samples_ms
                .push((now - sent).as_secs_f64() * 1000.0);
            frames.pending = None;
        }
    }
    frames.latest = Some((frame, click));
}

fn measure_frames(config: &Configuration) {
    let initiated = Instant::now();
    let mut display_selected = false;
    loop {
        std::thread::sleep(Duration::from_millis(20));
        if !display_selected {
            display_selected = prepare_stream(config.fps);
        }
        let Ok(mut state) = FRAMES.lock() else { return };
        let Some(frames) = state.as_mut() else { return };
        let now = Instant::now();
        let ended = frames.started.map_or_else(
            || now - initiated >= Duration::from_secs(45),
            |start| now - start >= Duration::from_secs(u64::from(config.seconds)),
        );
        if ended {
            if let Some(start) = frames.started {
                frames.result.effective_seconds = (now - start).as_secs_f64();
            }
            if let Some(last) = frames.last_change {
                let gap = (now - last).as_secs_f64() * 1000.0;
                if gap > 200.0 {
                    frames.result.freeze_gaps_ms.push(gap);
                }
            }
            frames.result.click_timeouts += u32::from(frames.pending.is_some());
            frames.result.direct = SESSION
                .lock()
                .ok()
                .and_then(|s| s.as_ref()?.lc.read().ok()?.direct);
            if frames.result.frames_presented > 0 {
                frames.result.marker_contrast =
                    frames.contrast_sum / f64::from(frames.result.frames_presented);
            }
            let data = serde_json::to_vec(&frames.result);
            *state = None;
            drop(state);
            let temporary = config.output.with_extension("part");
            if let Err(err) = data
                .map_err(hbb_common::anyhow::Error::from)
                .and_then(|data| std::fs::write(&temporary, data).map_err(Into::into))
                .and_then(|_| std::fs::rename(&temporary, &config.output).map_err(Into::into))
            {
                log::warn!("WAN benchmark result could not be saved: {err}");
            }
            return;
        }

        if frames.stop_clicks || frames.started.is_none() {
            continue;
        }
        if let Some((sent, _)) = frames.pending {
            if now - sent >= Duration::from_millis(1300) {
                frames.result.click_timeouts += 1;
                frames.pending = None;
                frames.stop_clicks = true;
            }
            continue;
        }
        if frames.started.is_some_and(|start| {
            now - start + Duration::from_millis(1500)
                >= Duration::from_secs(u64::from(config.seconds))
        }) {
            continue;
        }
        if frames
            .last_change
            .is_none_or(|last| now - last > Duration::from_millis(200))
            || frames
                .last_click
                .is_some_and(|last| now - last < Duration::from_millis(550))
        {
            continue;
        }
        if let Some((_, count)) = frames.latest {
            frames.last_click = Some(now);
            if click() {
                frames.pending = Some((now, count.wrapping_add(1)));
                frames.result.clicks_sent += 1;
            } else {
                frames.result.input_blocked += 1;
            }
        }
    }
}

fn prepare_stream(fps: Option<i32>) -> bool {
    let Ok(active) = SESSION.lock() else {
        return false;
    };
    let Some(session) = active.as_ref() else {
        return false;
    };
    let Some((primary, current)) = session.lc.read().ok().and_then(|login| {
        let info = login.peer_info.as_ref()?;
        let primary = info.displays.iter().position(|d| d.x == 0 && d.y == 0)?;
        Some((primary as i32, info.current_display))
    }) else {
        return false;
    };
    if current != primary {
        session.switch_display(primary);
    }
    if let Some(fps) = fps {
        let Ok(mut login) = session.lc.write() else {
            return false;
        };
        let message = login.set_custom_fps(fps, false);
        drop(login);
        session.send(crate::client::Data::Message(message));
    }
    true
}

fn read_marker(image: &scrap::ImageRgb, challenge: u32) -> Option<(u16, u8, f64)> {
    let (width, height) = (image.w, image.h);
    if width < 320 || height < 160 {
        return None;
    }
    let stride = image.raw.len() / height;
    if stride < 4 * width {
        return None;
    }
    let sample = |x: usize, y: usize| {
        let pixel = &image.raw[y * stride + x * 4..][..3];
        let b = u32::from(pixel[0]);
        let g = u32::from(pixel[1]);
        let r = u32::from(pixel[2]);
        (r, g, b)
    };
    let cell = width as f64 * 0.009;
    for dy in [0, 6, -6, 12, -12, 18, -18] {
        let y = (height as isize / 2 + dy) as usize;
        let mut payload = 0_u64;
        let mut low = 255;
        let mut high = 0;
        let mut valid = true;
        for i in 0..48 {
            let x = (width as f64 / 2.0 + (i as f64 - 23.5) * cell).round() as usize;
            let (r, g, b) = sample(x, y);
            if i < 2 {
                valid &= r < 100 && g > 150 && b > 150;
            } else if i >= 46 {
                valid &= r > 150 && g < 100 && b > 150;
            } else {
                let light = (r + g + b) / 3;
                payload = (payload << 1) | u64::from(light >= 160);
                low = low.min(light);
                high = high.max(light);
                valid &= !(85..160).contains(&light);
            }
            if !valid {
                break;
            }
        }
        if valid && payload >> 24 == u64::from(challenge) {
            return Some((
                (payload >> 8) as u16,
                payload as u8,
                f64::from(high - low) / 255.0,
            ));
        }
    }
    None
}
