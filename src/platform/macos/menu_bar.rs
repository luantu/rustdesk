use crate::client::translate;
use base::config::keys;
use hbb_common::{
    config::{self, Config, LanPeers, LocalConfig, PeerConfig},
    libc, log, tokio, toml, ResultType,
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    ffi::{c_char, CStr, CString},
    fs::{self, File, OpenOptions},
    io,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::Path,
    time::{Duration, Instant},
};
use tao::{
    event::{Event, StartCause},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::macos::{ActivationPolicy, EventLoopExtMacOS},
};

const STARTUP_ENV: &str = "RUSTDESK_MENU_BAR_STARTUP";
pub(crate) const SHOW_MAIN: &str = "--show-main";
const TRAY_ICON: &[u8] = include_bytes!("../../../res/mac-tray-dark-x2.png");

extern "C" {
    fn rustdesk_install_menu_bar(icon: *const u8, icon_len: usize, labels: *const c_char) -> bool;
}

pub(crate) fn enabled() -> bool {
    crate::is_rustdesk() && crate::ui_interface::get_builtin_option(keys::OPTION_HIDE_TRAY) != "Y"
}

pub(crate) fn prepare_startup(start_in_menu_bar: bool) {
    std::env::remove_var(STARTUP_ENV);
    if !start_in_menu_bar || !enabled() {
        return;
    }
    let ready = crate::check_process("--server", true)
        || crate::check_process("--tray", true)
        || launch_rustdesk(vec!["--tray".to_owned()]);
    if ready {
        std::env::set_var(STARTUP_ENV, "1");
    }
}

fn try_lock() -> io::Result<Option<File>> {
    let path = Config::file().with_extension("menu-bar.lock");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    // Keep the descriptor open for as long as this process owns the status item.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(Some(file));
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::WouldBlock {
        Ok(None)
    } else {
        Err(error)
    }
}

pub(crate) fn run() -> ResultType<()> {
    let mut lock = try_lock()?;
    if lock.is_none() && !crate::is_server() {
        return Ok(());
    }
    let labels = CString::new(serde_json::to_vec(&labels())?)?;
    let mut event_loop = EventLoopBuilder::new().build();
    event_loop.set_activation_policy(ActivationPolicy::Accessory);

    let mut installed = false;
    event_loop.run(move |event, _, control_flow| {
        if installed
            || !matches!(
                event,
                Event::NewEvents(StartCause::Init | StartCause::ResumeTimeReached { .. })
            )
        {
            return;
        }
        if lock.is_none() {
            match try_lock() {
                Ok(Some(file)) => lock = Some(file),
                Ok(None) => {
                    *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_secs(2));
                    return;
                }
                Err(error) => {
                    log::error!("Failed to reserve menu bar: {error}");
                    *control_flow = ControlFlow::Exit;
                    return;
                }
            }
        }

        if !crate::is_server() {
            crate::ui_interface::start_option_status_sync();
        }
        installed = unsafe {
            rustdesk_install_menu_bar(TRAY_ICON.as_ptr(), TRAY_ICON.len(), labels.as_ptr())
        };
        if installed {
            *control_flow = ControlFlow::Wait;
            // The status item needs the AppKit run loop to process its initial drawing.
            unsafe {
                use core_foundation::runloop::{CFRunLoopGetMain, CFRunLoopWakeUp};
                CFRunLoopWakeUp(CFRunLoopGetMain());
            }
        } else {
            log::error!("Failed to create the RustDesk menu bar item");
            *control_flow = ControlFlow::Exit;
        }
    });
}

fn labels() -> serde_json::Value {
    let language = LocalConfig::get_option_from_file("lang");
    let locale = sys_locale::get_locale()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let simplified = language == "zh-cn"
        || ((language.is_empty() || language == "default")
            && locale.starts_with("zh")
            && !["hant", "-tw", "_tw", "-hk", "_hk", "-mo", "_mo"]
                .iter()
                .any(|part| locale.contains(part)));
    let label = |english: &str, chinese: &str| {
        if simplified {
            chinese.to_owned()
        } else {
            translate(english.to_owned())
        }
    };
    serde_json::json!({
        "app": crate::get_app_name(),
        "devices": label("Recent connections and favorites", "最近连接与收藏"),
        "empty": label("No recent connections or favorites", "暂无最近连接或收藏"),
        "remote": label("Connect to a remote device", "连接远程设备"),
        "remotePlaceholder": label("Enter Remote ID", "输入远程 ID"),
        "connect": label("Connect", "连接"),
        "local": label("Your ID", "本机 ID"),
        "copy": label("Copy ID", "复制 ID"),
        "copied": label("Copied", "已复制"),
        "open": label("Open main window", "打开主窗口"),
        "ready": label("Ready", "就绪"),
        "connecting": label("Connecting...", "正在连接…"),
        "offline": label("Not ready", "未就绪"),
        "peerOnline": label("Online", "在线"),
        "peerOffline": label("Offline", "离线"),
        "peerStatusUnknown": label("Status unknown", "状态未知"),
        "failed": label("Could not open RustDesk", "无法打开 RustDesk"),
        "copyFailed": label("Copy failed", "复制失败"),
        "favorite": label("Favorites", "收藏"),
        "addFavorite": label("Add to Favorites", "收藏设备"),
        "removeFavorite": label("Remove from Favorites", "取消收藏"),
        "favoriteFailed": label("Could not save favorites", "无法保存收藏"),
        "stop": label("Stop service", "停止服务"),
        "quit": label("Quit", "退出"),
        "canConnect": !config::is_incoming_only(),
        "showLocal": !config::is_outgoing_only(),
        "canStop": crate::is_server()
            && crate::platform::macos::is_installed_daemon(false)
            && crate::ui_interface::get_builtin_option(keys::OPTION_HIDE_STOP_SERVICE) != "Y",
        "canQuit": !crate::is_server(),
    })
}

#[derive(Serialize)]
struct Device {
    id: String,
    name: String,
    platform: String,
    favorite: bool,
}

fn persisted_favorites() -> ResultType<Vec<String>> {
    // The main window writes favorites in a different process. Read the persisted
    // list on every open instead of using this process's cached LocalConfig.
    let config_path =
        Config::file().with_file_name(format!("{}_local.toml", crate::get_app_name()));
    match fs::read_to_string(config_path) {
        Ok(source) => Ok(toml::from_str::<LocalConfig>(&source)?.fav),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn update_favorites(ids: &[String], favorite: bool) -> i32 {
    match write_favorites(ids, favorite) {
        Ok(changed) => i32::from(changed),
        Err(error) => {
            log::warn!("Could not save RustDesk favorites: {error}");
            -1
        }
    }
}

fn write_favorites(ids: &[String], favorite: bool) -> ResultType<bool> {
    if config::is_incoming_only() || ids.iter().any(|id| id.is_empty() || id.len() > 4096) {
        hbb_common::bail!("Invalid favorite request");
    }
    let previous = persisted_favorites()?;
    let mut updated = previous.clone();
    if favorite {
        for id in ids {
            if !updated.contains(id) {
                updated.push(id.clone());
            }
        }
    } else {
        updated.retain(|id| !ids.contains(id));
    }
    if previous == updated {
        return Ok(false);
    }
    LocalConfig::set_fav(updated.clone());
    if !matches!(persisted_favorites(), Ok(persisted) if persisted == updated) {
        LocalConfig::set_fav(previous);
        hbb_common::bail!("Could not save favorites");
    }
    Ok(true)
}

fn devices() -> Vec<Device> {
    let favorites = persisted_favorites().unwrap_or_default();
    let paths = PeerConfig::get_vec_id_modified_time_path(&None);
    let paths_by_id: HashMap<_, _> = paths
        .iter()
        .map(|(id, _, path)| (id.as_str(), path))
        .collect();
    let lan = (!favorites.is_empty()).then(LanPeers::load);
    let mut seen = HashSet::new();
    let mut devices = Vec::new();

    for id in &favorites {
        if id.is_empty() || !seen.insert(id.as_str()) {
            continue;
        }
        let device = paths_by_id
            .get(id.as_str())
            .and_then(|path| read_peer(id, path, true))
            .unwrap_or_else(|| {
                let peer = lan
                    .as_ref()
                    .and_then(|lan| lan.peers.iter().find(|peer| peer.id == *id));
                Device {
                    id: id.clone(),
                    name: peer
                        .map(|peer| peer.hostname.as_str())
                        .filter(|name| !name.is_empty())
                        .unwrap_or(id)
                        .to_owned(),
                    platform: peer.map(|peer| peer.platform.clone()).unwrap_or_default(),
                    favorite: true,
                }
            });
        devices.push(device);
    }

    devices.extend(
        paths
            .iter()
            .filter(|(id, _, _)| !id.is_empty() && seen.insert(id.as_str()))
            .filter_map(|(id, _, path)| read_peer(id, path, false))
            .take(PeerConfig::BATCH_LOADING_COUNT),
    );
    devices
}

fn read_peer(id: &str, path: &Path, favorite: bool) -> Option<Device> {
    // The menu needs only display fields. In particular, loading it must not
    // migrate passwords or clean up legacy peer files as the full client can.
    let peer: PeerConfig = toml::from_str(&fs::read_to_string(path).ok()?).ok()?;
    if peer.info.platform.is_empty() {
        return None;
    }
    let name = peer
        .options
        .get("alias")
        .map(String::as_str)
        .filter(|value| !value.trim().is_empty())
        .or_else(|| (!peer.info.hostname.trim().is_empty()).then_some(peer.info.hostname.as_str()))
        .unwrap_or(id)
        .to_owned();
    Some(Device {
        id: id.to_owned(),
        name,
        platform: peer.info.platform,
        favorite,
    })
}

#[no_mangle]
extern "C" fn rustdesk_menu_bar_snapshot() -> *mut c_char {
    let devices = if config::is_incoming_only() {
        Vec::new()
    } else {
        devices()
    };
    let id = if config::is_outgoing_only() {
        String::new()
    } else if crate::is_server() {
        Config::get_id()
    } else {
        crate::ipc::get_id()
    };
    CString::new(serde_json::json!({ "devices": devices, "id": id }).to_string())
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
unsafe extern "C" fn rustdesk_menu_bar_free(data: *mut c_char) {
    if !data.is_null() {
        drop(unsafe { CString::from_raw(data) });
    }
}

#[no_mangle]
extern "C" fn rustdesk_menu_bar_status() -> i32 {
    let status = if crate::is_server() {
        config::get_online_state()
    } else {
        i64::from(crate::ui_interface::get_connect_status().status_num)
    };
    status.signum() as i32
}

#[no_mangle]
unsafe extern "C" fn rustdesk_menu_bar_peer_statuses(ids: *const c_char) -> *mut c_char {
    if ids.is_null() {
        return std::ptr::null_mut();
    }
    let Ok(mut ids) =
        serde_json::from_slice::<Vec<String>>(unsafe { CStr::from_ptr(ids) }.to_bytes())
    else {
        return std::ptr::null_mut();
    };
    // This query only knows the configured rendezvous server. Direct addresses
    // and IDs on other servers have no status from this response.
    ids.retain(|id| crate::is_valid_untrusted_peer_id(id) && !id.contains(['@', ':', '.']));
    if ids.is_empty() {
        return std::ptr::null_mut();
    }

    // Called from the native menu's background queue, outside any Rust runtime.
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return std::ptr::null_mut();
    };
    let Ok(Ok(Some((online, offline)))) = runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(8),
            crate::client::peer_online::query_online_states_response(&ids),
        )
        .await
    }) else {
        return std::ptr::null_mut();
    };
    let statuses: HashMap<_, _> = online
        .into_iter()
        .map(|id| (id, true))
        .chain(offline.into_iter().map(|id| (id, false)))
        .collect();
    serde_json::to_vec(&statuses)
        .ok()
        .and_then(|data| CString::new(data).ok())
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

#[tokio::main(flavor = "current_thread")]
async fn persist_menu_bar_favorites(
    ids: Vec<String>,
    favorite: bool,
    start: bool,
) -> ResultType<i32> {
    use crate::ipc::{connect, Data};
    let mut connection = match connect(300, "_url").await {
        Ok(connection) => connection,
        Err(_) if start => {
            if !crate::check_process("", true) && !launch_rustdesk(Vec::new()) {
                hbb_common::bail!("Could not start RustDesk to save favorites");
            }
            let mut connection = None;
            for _ in 0..30 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if let Ok(stream) = connect(200, "_url").await {
                    connection = Some(stream);
                    break;
                }
            }
            connection.ok_or_else(|| hbb_common::anyhow::anyhow!("RustDesk is not ready"))?
        }
        Err(error) => return Err(error),
    };
    connection
        .send(&Data::MenuBarFavorite(ids.clone(), favorite, None))
        .await?;
    match connection.next_timeout(1000).await? {
        Some(Data::MenuBarFavorite(response_ids, response_favorite, Some(result)))
            if response_ids == ids && response_favorite == favorite =>
        {
            Ok(result)
        }
        _ => hbb_common::bail!("RustDesk could not save the favorite"),
    }
}

#[no_mangle]
unsafe extern "C" fn rustdesk_menu_bar_set_favorite(
    id: *const c_char,
    favorite: bool,
) -> *mut c_char {
    if id.is_null() {
        return std::ptr::null_mut();
    }
    let Ok(id) = (unsafe { CStr::from_ptr(id) }).to_str() else {
        return std::ptr::null_mut();
    };
    if !matches!(
        persist_menu_bar_favorites(vec![id.to_owned()], favorite, true),
        Ok(0 | 1)
    ) {
        return std::ptr::null_mut();
    }
    serde_json::to_vec(&serde_json::json!({ "devices": devices() }))
        .ok()
        .and_then(|data| CString::new(data).ok())
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

// Both the Flutter window and the menu bar use the same IPC listener to serialize writes.
#[no_mangle]
unsafe extern "C" fn rustdesk_set_macos_favorites(ids: *const c_char, favorite: bool) -> i32 {
    if ids.is_null() {
        return -1;
    }
    let Ok(ids) = serde_json::from_slice::<Vec<String>>(unsafe { CStr::from_ptr(ids) }.to_bytes())
    else {
        return -1;
    };
    match persist_menu_bar_favorites(ids, favorite, false) {
        Ok(result) => result,
        Err(error) => {
            log::warn!("Could not save RustDesk favorites: {error}");
            -1
        }
    }
}

#[no_mangle]
unsafe extern "C" fn rustdesk_menu_bar_activate(target: *const c_char) -> bool {
    let (link, fallback) = if target.is_null() {
        (crate::get_uri_prefix(), SHOW_MAIN.to_owned())
    } else {
        if config::is_incoming_only() {
            return false;
        }
        let Ok(id) = (unsafe { CStr::from_ptr(target) }).to_str() else {
            return false;
        };
        let id: String = id.chars().filter(|c| !c.is_whitespace()).collect();
        if id.is_empty() {
            return false;
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("target-id", &id)
            .finish();
        let link = format!("{}connect/?{query}", crate::get_uri_prefix());
        (link.clone(), link)
    };

    crate::ipc::send_url_scheme(link).is_ok() || launch_rustdesk(vec![fallback])
}

fn launch_rustdesk(args: Vec<String>) -> bool {
    match crate::run_me(args) {
        Ok(mut child) => {
            std::thread::spawn(move || {
                if let Err(error) = child.wait() {
                    log::warn!("Failed to wait for menu bar action: {error}");
                }
            });
            true
        }
        Err(error) => {
            log::warn!("Failed to open RustDesk from the menu bar: {error}");
            false
        }
    }
}

#[no_mangle]
extern "C" fn rustdesk_menu_bar_stop_service() {
    let _ = crate::platform::uninstall_service(false, false);
}

#[no_mangle]
extern "C" fn rustdesk_menu_bar_close_windows() {
    if let Err(error) = crate::ipc::close_all_instances() {
        log::debug!("Could not close RustDesk windows from the menu bar: {error}");
    }
}
