#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(not(target_os = "windows"))]
fn main() {
    eprintln!("AgentTokenMonitor desktop binary is only supported on Windows.");
    std::process::exit(1);
}

#[cfg(target_os = "windows")]
mod app {
    use agent_token_monitor::adapters::{home_dir, DiscoveryConfig};
    use agent_token_monitor::default_paths;
    use agent_token_monitor::engine::TelemetryEngine;
    use agent_token_monitor::{fx, pricing, server};
    use serde::{Deserialize, Serialize};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tao::dpi::LogicalSize;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
    use tao::platform::windows::WindowExtWindows;
    use tao::window::{Icon as WindowIcon, WindowBuilder};
    use tray_icon::menu::{
        CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
    };
    use tray_icon::{Icon as TrayIcon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
    };
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };
    use wry::{WebContext, WebViewBuilder};

    const WINDOW_TITLE: &str = "Agent Token & API 价值实时监控";
    const DEFAULT_PORT: u16 = 18924;
    const ICON_RGBA: &[u8] = include_bytes!("../../windows/icon_64.rgba");
    const MUTEX_NAME: &str = "Local\\AgentTokenMonitor_SingleInstance_v1";
    const RUN_REG_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const RUN_REG_VALUE: &str = "AgentTokenMonitor";

    const WINDOWS_PRESETS: &[(&str, &str)] = &[
        ("today", "今日"),
        ("last_7d", "近 7 天"),
        ("since_monday", "本周"),
        ("last_24h", "近 24 小时"),
        ("last_5h", "近 5 小时"),
        ("last_1h", "近 1 小时"),
        ("all_time", "全部"),
    ];

    #[derive(Debug, Clone, Serialize, Deserialize)]
    struct DesktopPrefs {
        #[serde(default = "default_preset")]
        preset: String,
        #[serde(default)]
        custom_start: String,
        #[serde(default)]
        custom_end: String,
        #[serde(default = "default_tz")]
        tz: String,
        #[serde(default = "default_currency")]
        currency: String,
        #[serde(default = "default_fx")]
        fx_rate: f64,
        #[serde(default)]
        always_on_top: bool,
    }

    fn default_preset() -> String {
        "today".to_string()
    }
    fn default_tz() -> String {
        "local".to_string()
    }
    fn default_currency() -> String {
        "USD".to_string()
    }
    fn default_fx() -> f64 {
        7.20
    }

    impl Default for DesktopPrefs {
        fn default() -> Self {
            Self {
                preset: default_preset(),
                custom_start: String::new(),
                custom_end: String::new(),
                tz: default_tz(),
                currency: default_currency(),
                fx_rate: default_fx(),
                always_on_top: false,
            }
        }
    }

    #[derive(Debug, Clone)]
    enum UserEvent {
        SummaryUpdated(String),
        EvalJs(String),
        ReloadWebView,
        Toast(String),
        #[allow(dead_code)]
        ShowWindow,
        MenuEvent(tray_icon::menu::MenuEvent),
        TrayEvent(TrayIconEvent),
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn acquire_single_instance_or_activate() -> bool {
        let mutex_w = to_wide(MUTEX_NAME);
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, mutex_w.as_ptr());
            if !handle.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
                let title_w = to_wide(WINDOW_TITLE);
                let hwnd = FindWindowW(std::ptr::null(), title_w.as_ptr());
                if !hwnd.is_null() {
                    ShowWindow(hwnd, SW_RESTORE);
                    SetForegroundWindow(hwnd);
                }
                return false;
            }
        }
        true
    }

    fn set_dark_titlebar(hwnd: isize) {
        let dark: i32 = 1;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd as _,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                &dark as *const i32 as *const _,
                std::mem::size_of::<i32>() as u32,
            );
        }
    }

    fn prefs_path() -> PathBuf {
        let cfg_dir = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join(".config"))
            .join("agent-token-monitor");
        cfg_dir.join("desktop_prefs.json")
    }

    fn load_prefs() -> DesktopPrefs {
        let p = prefs_path();
        std::fs::read_to_string(p)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save_prefs(prefs: &DesktopPrefs) {
        let p = prefs_path();
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(prefs) {
            let _ = std::fs::write(p, json);
        }
    }

    fn is_autostart_enabled() -> bool {
        let subkey = to_wide(RUN_REG_SUBKEY);
        let name = to_wide(RUN_REG_VALUE);
        unsafe {
            let mut hkey = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
                return false;
            }
            let mut val_type: u32 = 0;
            let mut size: u32 = 0;
            let status = RegQueryValueExW(
                hkey,
                name.as_ptr(),
                std::ptr::null(),
                &mut val_type,
                std::ptr::null_mut(),
                &mut size,
            );
            RegCloseKey(hkey);
            status == 0 && size > 0
        }
    }

    fn set_autostart(enabled: bool) {
        let subkey = to_wide(RUN_REG_SUBKEY);
        let name = to_wide(RUN_REG_VALUE);
        unsafe {
            let mut hkey = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey) != 0 {
                return;
            }
            if enabled {
                if let Ok(exe) = std::env::current_exe() {
                    let cmd = format!("\"{}\"", exe.display());
                    let data = to_wide(&cmd);
                    let byte_len = (data.len() * std::mem::size_of::<u16>()) as u32;
                    let _ = RegSetValueExW(
                        hkey,
                        name.as_ptr(),
                        0,
                        REG_SZ,
                        data.as_ptr() as *const u8,
                        byte_len,
                    );
                }
            } else {
                let _ = RegDeleteValueW(hkey, name.as_ptr());
            }
            RegCloseKey(hkey);
        }
    }

    fn format_tokens(t: u64) -> String {
        if t >= 1_000_000_000 {
            format!("{:.2}B", t as f64 / 1e9)
        } else if t >= 1_000_000 {
            format!("{:.2}M", t as f64 / 1e6)
        } else if t >= 1_000 {
            format!("{:.1}K", t as f64 / 1e3)
        } else {
            format!("{t}")
        }
    }

    fn preset_label(preset: &str) -> &'static str {
        for (k, v) in WINDOWS_PRESETS {
            if *k == preset {
                return v;
            }
        }
        "自定义"
    }

    fn format_summary_line(engine: &TelemetryEngine, prefs: &DesktopPrefs, refresh: bool) -> String {
        let tz = if prefs.tz.eq_ignore_ascii_case("local") || prefs.tz.trim().is_empty() {
            None
        } else {
            prefs.tz.parse::<f64>().ok()
        };
        let start = if prefs.preset == "custom" && !prefs.custom_start.is_empty() {
            Some(prefs.custom_start.as_str())
        } else {
            None
        };
        let end = if prefs.preset == "custom" && !prefs.custom_end.is_empty() {
            Some(prefs.custom_end.as_str())
        } else {
            None
        };
        let payload = engine.compute_payload(&prefs.preset, "all", start, end, tz, refresh);
        let money = if prefs.currency.eq_ignore_ascii_case("CNY") {
            let rate = if prefs.fx_rate > 0.0 {
                prefs.fx_rate
            } else {
                7.20
            };
            format!("¥{:.2}", payload.summary.cost_total * rate)
        } else {
            format!("${:.2}", payload.summary.cost_total)
        };
        format!(
            "{}: {} tok · {} · {}次",
            preset_label(&prefs.preset),
            format_tokens(payload.summary.grand_total),
            money,
            payload.summary.calls
        )
    }

    fn check_existing_server_healthy(port: u16) -> bool {
        let url = format!("http://127.0.0.1:{port}/api/health");
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()
            .map(|rt| {
                rt.block_on(async move {
                    reqwest::Client::builder()
                        .timeout(Duration::from_millis(700))
                        .build()
                        .ok()?
                        .get(url)
                        .send()
                        .await
                        .ok()
                        .map(|r| r.status().is_success())
                })
                .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    fn start_embedded_server(engine: Arc<TelemetryEngine>) -> u16 {
        let (tx, rx) = std::sync::mpsc::sync_channel::<u16>(1);
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");

            rt.block_on(async move {
                let addr_default = format!("127.0.0.1:{DEFAULT_PORT}");
                let listener = match tokio::net::TcpListener::bind(&addr_default).await {
                    Ok(l) => l,
                    Err(_) => {
                        if check_existing_server_healthy(DEFAULT_PORT) {
                            let _ = tx.send(DEFAULT_PORT);
                            return;
                        }
                        tokio::net::TcpListener::bind("127.0.0.1:0")
                            .await
                            .expect("bind fallback port")
                    }
                };
                let port = listener.local_addr().expect("local addr").port();
                let _ = tx.send(port);

                // Async cache warm-up so UI responds immediately.
                let bg = Arc::clone(&engine);
                tokio::task::spawn_blocking(move || {
                    bg.refresh_snapshot();
                });

                let router = server::build_router(engine);
                let _ = axum::serve(listener, router).await;
            });
        });

        rx.recv().unwrap_or(DEFAULT_PORT)
    }

    fn open_in_browser(url: &str) {
        let _ = Command::new("cmd").args(["/C", "start", "", url]).spawn();
    }

    fn export_csv_to_downloads(url: String, proxy: EventLoopProxy<UserEvent>) {
        std::thread::spawn(move || {
            let res = (|| -> anyhow::Result<PathBuf> {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let bytes = rt.block_on(async {
                    let client = reqwest::Client::builder()
                        .timeout(Duration::from_secs(30))
                        .build()?;
                    let resp = client.get(&url).send().await?.error_for_status()?;
                    resp.bytes().await.map_err(anyhow::Error::from)
                })?;
                let downloads = home_dir().join("Downloads");
                std::fs::create_dir_all(&downloads)?;
                let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
                let out_path = downloads.join(format!("agent-token-monitor-{stamp}.csv"));
                std::fs::write(&out_path, &bytes)?;
                Ok(out_path)
            })();

            match res {
                Ok(path) => {
                    let _ = Command::new("explorer")
                        .arg(format!("/select,{}", path.display()))
                        .spawn();
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default();
                    let _ = proxy.send_event(UserEvent::Toast(format!("已导出 CSV: {name}")));
                }
                Err(e) => {
                    let _ = proxy.send_event(UserEvent::Toast(format!("导出 CSV 失败: {e}")));
                }
            }
        });
    }

    fn webview_data_dir() -> PathBuf {
        std::env::var("LOCALAPPDATA")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(home_dir)
            .join("AgentTokenMonitor")
            .join("WebView2")
    }

    fn js_escape(s: &str) -> String {
        serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
    }

    pub fn run() {
        if !acquire_single_instance_or_activate() {
            return;
        }

        let (cache_db, pricing_override, or_cache, fx_cache) = default_paths();
        let engine = Arc::new(
            TelemetryEngine::new(
                DiscoveryConfig::default_for_home(),
                Some(&cache_db),
                pricing_override,
                or_cache,
                fx_cache,
            )
            .expect("initialize telemetry engine"),
        );

        let port = start_embedded_server(Arc::clone(&engine));
        let dashboard_url = format!("http://127.0.0.1:{port}/");

        let prefs = Arc::new(Mutex::new(load_prefs()));

        let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
        let proxy = event_loop.create_proxy();

        // Route tray and menu events into tao event loop.
        let p_menu = proxy.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |ev| {
            let _ = p_menu.send_event(UserEvent::MenuEvent(ev));
        })));
        let p_tray = proxy.clone();
        TrayIconEvent::set_event_handler(Some(move |ev| {
            let _ = p_tray.send_event(UserEvent::TrayEvent(ev));
        }));

        // Build main window.
        let win_icon = WindowIcon::from_rgba(ICON_RGBA.to_vec(), 64, 64).ok();
        let initial_topmost = prefs.lock().unwrap().always_on_top;
        let window = WindowBuilder::new()
            .with_title(WINDOW_TITLE)
            .with_inner_size(LogicalSize::new(1380.0, 880.0))
            .with_min_inner_size(LogicalSize::new(980.0, 640.0))
            .with_window_icon(win_icon)
            .with_always_on_top(initial_topmost)
            .build(&event_loop)
            .expect("create window");
        set_dark_titlebar(window.hwnd());

        // Build WebView2 with native bridge shim.
        let data_dir = webview_data_dir();
        let _ = std::fs::create_dir_all(&data_dir);
        let mut web_ctx = WebContext::new(Some(data_dir));

        let init_script = r#"
window.__atmUseBrowserSnapshot = true;
if (!window.webkit) window.webkit = {};
if (!window.webkit.messageHandlers) window.webkit.messageHandlers = {};
window.webkit.messageHandlers.agentTokenMonitor = {
  postMessage: function(msg) {
    try {
      window.ipc && window.ipc.postMessage(JSON.stringify(msg));
    } catch (e) {}
  }
};
"#;

        let p_ipc = proxy.clone();
        let prefs_ipc = Arc::clone(&prefs);
        let engine_ipc = Arc::clone(&engine);
        let webview = WebViewBuilder::new_with_web_context(&mut web_ctx)
            .with_url(&dashboard_url)
            .with_background_color((7, 11, 20, 255))
            .with_initialization_script(init_script)
            .with_ipc_handler(move |req| {
                let Ok(val) = serde_json::from_str::<serde_json::Value>(req.body()) else {
                    return;
                };
                match val.get("action").and_then(|v| v.as_str()) {
                    Some("syncPrefs") => {
                        let mut p = prefs_ipc.lock().unwrap();
                        if let Some(s) = val.get("preset").and_then(|v| v.as_str()) {
                            if !s.is_empty() {
                                p.preset = s.to_string();
                            }
                        }
                        if let Some(s) = val.get("customStart").and_then(|v| v.as_str()) {
                            p.custom_start = s.to_string();
                        }
                        if let Some(s) = val.get("customEnd").and_then(|v| v.as_str()) {
                            p.custom_end = s.to_string();
                        }
                        if let Some(s) = val.get("tz").and_then(|v| v.as_str()) {
                            p.tz = s.to_string();
                        }
                        if let Some(s) = val.get("currency").and_then(|v| v.as_str()) {
                            p.currency = s.to_string();
                        }
                        if let Some(f) = val.get("fxRate").and_then(|v| v.as_f64()) {
                            if f > 0.0 {
                                p.fx_rate = f;
                            }
                        }
                        save_prefs(&p);
                        let snapshot = p.clone();
                        drop(p);
                        let line = format_summary_line(&engine_ipc, &snapshot, false);
                        let _ = p_ipc.send_event(UserEvent::SummaryUpdated(line));
                    }
                    Some("exportCsv") => {
                        if let Some(url) = val.get("url").and_then(|v| v.as_str()) {
                            export_csv_to_downloads(url.to_string(), p_ipc.clone());
                        }
                    }
                    _ => {}
                }
            })
            .build(&window)
            .expect("create webview2");

        // Build system tray menu.
        let tray_menu = Menu::new();
        let item_header = MenuItem::new("⚡ Agent Token Monitor", false, None);
        let item_summary = MenuItem::new("正在扫描本地 Agent 数据…", false, None);
        let item_open = MenuItem::new("打开监控面板", true, None);
        let item_browser = MenuItem::new("在浏览器中打开", true, None);
        let item_refresh = MenuItem::new("立即刷新扫描", true, None);

        let sub_window = Submenu::new("统计窗口", true);
        let mut win_items: Vec<(String, CheckMenuItem)> = Vec::new();
        let cur_preset = prefs.lock().unwrap().preset.clone();
        for (key, label) in WINDOWS_PRESETS {
            let item = CheckMenuItem::new(*label, true, cur_preset == *key, None);
            let _ = sub_window.append(&item);
            win_items.push((key.to_string(), item));
        }

        let item_topmost = CheckMenuItem::new("窗口置顶", true, initial_topmost, None);
        let item_autostart = CheckMenuItem::new("开机自启动", true, is_autostart_enabled(), None);
        let item_sync_pricing = MenuItem::new("同步 OpenRouter 单价", true, None);
        let item_refresh_fx = MenuItem::new("刷新 USD→CNY 汇率", true, None);
        let item_quit = MenuItem::new("退出", true, None);

        let _ = tray_menu.append(&item_header);
        let _ = tray_menu.append(&item_summary);
        let _ = tray_menu.append(&PredefinedMenuItem::separator());
        let _ = tray_menu.append(&item_open);
        let _ = tray_menu.append(&item_browser);
        let _ = tray_menu.append(&item_refresh);
        let _ = tray_menu.append(&sub_window);
        let _ = tray_menu.append(&PredefinedMenuItem::separator());
        let _ = tray_menu.append(&item_topmost);
        let _ = tray_menu.append(&item_autostart);
        let _ = tray_menu.append(&PredefinedMenuItem::separator());
        let _ = tray_menu.append(&item_sync_pricing);
        let _ = tray_menu.append(&item_refresh_fx);
        let _ = tray_menu.append(&PredefinedMenuItem::separator());
        let _ = tray_menu.append(&item_quit);

        let tray_icon_img = TrayIcon::from_rgba(ICON_RGBA.to_vec(), 64, 64).expect("tray icon");
        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(tray_menu))
            .with_tooltip("Agent Token Monitor")
            .with_icon(tray_icon_img)
            .with_menu_on_left_click(false)
            .build()
            .expect("create tray icon");

        // Background polling thread (every 10s) to update tray tooltip & summary menu item.
        {
            let eng = Arc::clone(&engine);
            let pr = Arc::clone(&prefs);
            let p_poll = proxy.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(900));
                loop {
                    let snap = pr.lock().unwrap().clone();
                    let line = format_summary_line(&eng, &snap, true);
                    let _ = p_poll.send_event(UserEvent::SummaryUpdated(line));
                    std::thread::sleep(Duration::from_secs(10));
                }
            });
        }

        event_loop.run(move |event, _, control_flow| {
            *control_flow = ControlFlow::Wait;

            match event {
                Event::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                } => {
                    window.set_visible(false);
                }
                Event::UserEvent(UserEvent::ShowWindow) => {
                    window.set_minimized(false);
                    window.set_visible(true);
                    window.set_focus();
                }
                Event::UserEvent(UserEvent::SummaryUpdated(line)) => {
                    item_summary.set_text(&line);
                    let _ = tray_icon.set_tooltip(Some(format!("Agent Token Monitor\n{line}")));
                }
                Event::UserEvent(UserEvent::EvalJs(js)) => {
                    let _ = webview.evaluate_script(&js);
                }
                Event::UserEvent(UserEvent::ReloadWebView) => {
                    let _ = webview.load_url(&dashboard_url);
                }
                Event::UserEvent(UserEvent::Toast(msg)) => {
                    let js = format!(
                        "(function(m){{var el=document.getElementById('toast');if(el){{el.textContent=m;el.classList.add('show');clearTimeout(window.__atmToastTimer);window.__atmToastTimer=setTimeout(function(){{el.classList.remove('show');}},2600);}}}})({});",
                        js_escape(&msg)
                    );
                    let _ = webview.evaluate_script(&js);
                }
                Event::UserEvent(UserEvent::TrayEvent(ev)) => match ev {
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                    | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } => {
                        window.set_minimized(false);
                        window.set_visible(true);
                        window.set_focus();
                    }
                    _ => {}
                },
                Event::UserEvent(UserEvent::MenuEvent(ev)) => {
                    let id = ev.id;
                    if id == item_open.id() {
                        window.set_minimized(false);
                        window.set_visible(true);
                        window.set_focus();
                    } else if id == item_browser.id() {
                        open_in_browser(&dashboard_url);
                    } else if id == item_refresh.id() {
                        let eng = Arc::clone(&engine);
                        let pr = Arc::clone(&prefs);
                        let p2 = proxy.clone();
                        std::thread::spawn(move || {
                            eng.refresh_snapshot();
                            let snap = pr.lock().unwrap().clone();
                            let line = format_summary_line(&eng, &snap, false);
                            let _ = p2.send_event(UserEvent::SummaryUpdated(line));
                            let _ = p2.send_event(UserEvent::ReloadWebView);
                        });
                    } else if id == item_topmost.id() {
                        let mut p = prefs.lock().unwrap();
                        p.always_on_top = !p.always_on_top;
                        let next = p.always_on_top;
                        save_prefs(&p);
                        drop(p);
                        item_topmost.set_checked(next);
                        window.set_always_on_top(next);
                    } else if id == item_autostart.id() {
                        let next = !is_autostart_enabled();
                        set_autostart(next);
                        item_autostart.set_checked(is_autostart_enabled());
                    } else if id == item_sync_pricing.id() {
                        let eng = Arc::clone(&engine);
                        let p2 = proxy.clone();
                        std::thread::spawn(move || {
                            let rt = tokio::runtime::Builder::new_current_thread()
                                .enable_all()
                                .build();
                            let msg = match rt {
                                Ok(rt) => rt.block_on(async {
                                    let val = pricing::fetch_openrouter_models().await?;
                                    let res = eng.apply_openrouter_pricing(&val)?;
                                    Ok::<_, anyhow::Error>(format!(
                                        "已同步 {} 条 OpenRouter 单价",
                                        res.models_synced
                                    ))
                                }),
                                Err(e) => Err(e.into()),
                            };
                            match msg {
                                Ok(m) => {
                                    let _ = p2.send_event(UserEvent::ReloadWebView);
                                    let _ = p2.send_event(UserEvent::Toast(m));
                                }
                                Err(e) => {
                                    let _ = p2.send_event(UserEvent::Toast(format!("单价同步失败: {e}")));
                                }
                            }
                        });
                    } else if id == item_refresh_fx.id() {
                        let eng = Arc::clone(&engine);
                        let pr = Arc::clone(&prefs);
                        let p2 = proxy.clone();
                        std::thread::spawn(move || {
                            let rt = tokio::runtime::Builder::new_current_thread()
                                .enable_all()
                                .build();
                            let res = match rt {
                                Ok(rt) => rt.block_on(async {
                                    let (source, rate, date) = fx::fetch_live_usd_cny().await?;
                                    eng.apply_fx_rate(source, rate, date)
                                }),
                                Err(e) => Err(e.into()),
                            };
                            match res {
                                Ok(info) => {
                                    let mut p = pr.lock().unwrap();
                                    p.fx_rate = info.rate;
                                    save_prefs(&p);
                                    let snap = p.clone();
                                    drop(p);
                                    let line = format_summary_line(&eng, &snap, false);
                                    let _ = p2.send_event(UserEvent::SummaryUpdated(line));
                                    let _ = p2.send_event(UserEvent::EvalJs(
                                        "window.__atmSyncFx && window.__atmSyncFx();".to_string(),
                                    ));
                                    let _ = p2.send_event(UserEvent::Toast(format!(
                                        "汇率已刷新: {:.4} ({})",
                                        info.rate, info.source
                                    )));
                                }
                                Err(e) => {
                                    let _ = p2.send_event(UserEvent::Toast(format!("汇率刷新失败: {e}")));
                                }
                            }
                        });
                    } else if id == item_quit.id() {
                        *control_flow = ControlFlow::Exit;
                    } else {
                        for (key, item) in &win_items {
                            if id == item.id() {
                                for (k2, i2) in &win_items {
                                    i2.set_checked(k2 == key);
                                }
                                let mut p = prefs.lock().unwrap();
                                p.preset = key.clone();
                                save_prefs(&p);
                                let snap = p.clone();
                                drop(p);
                                let line = format_summary_line(&engine, &snap, false);
                                item_summary.set_text(&line);
                                let _ = tray_icon.set_tooltip(Some(format!(
                                    "Agent Token Monitor\n{line}"
                                )));
                                let js = format!(
                                    "window.__atmApplyPrefsFromNative && window.__atmApplyPrefsFromNative({{ preset: {} }});",
                                    js_escape(key)
                                );
                                let _ = webview.evaluate_script(&js);
                                break;
                            }
                        }
                    }
                }
                _ => {}
            }
        });
    }
}

#[cfg(target_os = "windows")]
fn main() {
    app::run();
}
