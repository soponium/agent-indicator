#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
#[cfg(windows)]
mod flyout;
/// Linux trays (StatusNotifierItem) report no hover, so there the expanded indicator is a GTK
/// window opened by a left click (trays that send Activate) or from the menu ("詳細を表示").
#[cfg(not(windows))]
#[path = "flyout_gtk.rs"]
mod flyout;
mod icon;
mod model;
mod providers;
mod startup;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use flyout::Anchor;

use model::{Agent, FetchError, Snapshot};

const BASE_INTERVAL: Duration = Duration::from_secs(5 * 60);
const MIN_INTERVAL: Duration = Duration::from_secs(60);
const AUTH_INTERVAL: Duration = Duration::from_secs(30 * 60);
const RATE_LIMIT_INTERVAL: Duration = Duration::from_secs(15 * 60);
const MAX_BACKOFF: Duration = Duration::from_secs(30 * 60);
const RESET_GRACE: Duration = Duration::from_secs(30);
const RESUME_DELAY: Duration = Duration::from_secs(15);
/// No keyboard/mouse input for this long counts as away (Windows only).
const IDLE_AFTER: Duration = Duration::from_secs(10 * 60);
/// Polling interval while away; input wakes the worker for an immediate fetch.
const IDLE_INTERVAL: Duration = Duration::from_secs(30 * 60);

enum UserEvent {
    Update(Agent, Result<Snapshot, FetchError>),
    Menu(String),
    Tray(TrayIconEvent),
    /// Every minute, so "あと…" countdowns stay current between fetches.
    Tick,
}

struct Entry {
    agent: Agent,
    tray: Option<TrayIcon>,
    /// Kept for the app's lifetime and edited in place: replacing it would destroy an
    /// HMENU that may be open on screen while a background update arrives.
    menu: Menu,
    last: Option<Snapshot>,
    error: Option<FetchError>,
    /// Whether the tray icon is currently visible (avoids redundant Shell_NotifyIcon calls).
    shown: bool,
    refresh: Sender<()>,
    paused: Arc<AtomicBool>,
}

fn main() {
    if std::env::args().any(|a| a == "--once") {
        print_once();
        return;
    }
    if !acquire_single_instance() {
        return;
    }

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    {
        let proxy = proxy.clone();
        let proxy = std::sync::Mutex::new(proxy);
        let _ = MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
            if let Ok(p) = proxy.lock() {
                let _ = p.send_event(UserEvent::Menu(e.id().0.clone()));
            }
        })));
        let proxy = std::sync::Mutex::new(event_loop.create_proxy());
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            if let Ok(p) = proxy.lock() {
                let _ = p.send_event(UserEvent::Tray(e));
            }
        }));
    }

    {
        let proxy = proxy.clone();
        std::thread::spawn(move || {
            while proxy.send_event(UserEvent::Tick).is_ok() {
                std::thread::sleep(Duration::from_secs(60));
            }
        });
    }

    let mut cfg = load_config();
    let mut entries: Vec<Entry> = Agent::ALL
        .iter()
        .map(|&agent| {
            let (tx, rx) = mpsc::channel();
            let paused = Arc::new(AtomicBool::new(cfg.config.show(agent) == config::Show::Hidden));
            let p = proxy.clone();
            let w_paused = Arc::clone(&paused);
            std::thread::spawn(move || worker(agent, p, rx, w_paused));
            Entry { agent, tray: None, menu: Menu::new(), last: None, error: None, shown: false, refresh: tx, paused }
        })
        .collect();

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            // Icons are created on the first result, so agents with no used window never flash up.
            // If every agent starts hidden, apply_visibility creates the fallback icon right away.
            Event::NewEvents(StartCause::Init) => {
                flyout::init();
                apply_visibility(&mut entries, &cfg);
            }
            Event::UserEvent(UserEvent::Update(agent, result)) => {
                if let Some(e) = entries.iter_mut().find(|e| e.agent == agent) {
                    match result {
                        Ok(s) => {
                            e.last = Some(s);
                            e.error = None;
                        }
                        Err(err) => e.error = Some(err),
                    }
                    refresh_tray(e, &cfg);
                }
                apply_visibility(&mut entries, &cfg);
                #[cfg(not(windows))]
                if std::env::var_os("AGENT_INDICATOR_OPEN_DETAILS").is_some()
                    && flyout::shown_agent().is_none()
                    && let Some(e) = entries.iter().find(|e| e.last.as_ref().is_some_and(|s| !s.windows.is_empty()))
                {
                    flyout::show(flyout_content(e, &cfg.config));
                }
            }
            Event::UserEvent(UserEvent::Menu(id)) => match id.as_str() {
                "quit" => {
                    flyout::hide();
                    for e in &mut entries {
                        e.tray = None; // removes the icon immediately
                    }
                    *control_flow = ControlFlow::Exit;
                }
                #[cfg(not(windows))]
                id if id.starts_with("details:") => {
                    if let Some(e) = entries.iter().find(|e| id == format!("details:{}", e.agent.key())) {
                        flyout::show(flyout_content(e, &cfg.config));
                    }
                }
                "refresh" => {
                    reload_if_changed(&mut cfg, &mut entries);
                    entries.iter().for_each(|e| {
                        if !e.paused.load(Ordering::Acquire) {
                            let _ = e.refresh.send(());
                        }
                    });
                }
                "style:rings" | "style:split" => {
                    let style = if id == "style:split" { config::Style::Split } else { config::Style::Rings };
                    finish_config_write(config::set_style(style), &mut cfg, &mut entries);
                }
                id if id.starts_with("show:") => {
                    if let Some((agent, show)) = parse_show_menu_id(id) {
                        finish_config_write(config::set_agent(agent, show), &mut cfg, &mut entries);
                    }
                }
                "open_config" => config::open_in_editor(),
                "startup" => {
                    startup::set_enabled(!startup::is_enabled());
                    entries.iter().for_each(|e| refresh_tray(e, &cfg));
                }
                _ => {}
            },
            Event::UserEvent(UserEvent::Tray(ev)) => on_tray_event(&entries, ev, &cfg.config),
            Event::UserEvent(UserEvent::Tick) => {
                // A reload has just redrawn every icon, menu and the flyout.
                if reload_if_changed(&mut cfg, &mut entries) {
                    return;
                }
                for e in &entries {
                    if flyout::shown_agent() == Some(e.agent) {
                        flyout::update(flyout_content(e, &cfg.config));
                    }
                    // Windows menus are rebuilt only on fetch (a rebuild could disturb an open
                    // menu); the flyout is always fresh there. Linux shows menu + tooltip only.
                    // The menu goes first: see refresh_tray.
                    #[cfg(not(windows))]
                    if let Some(tray) = &e.tray {
                        fill_menu(e, &cfg);
                        set_tooltip(tray, e);
                    }
                }
            }
            _ => {}
        }
    });
}

fn load_config() -> config::Loaded {
    let loaded = config::load();
    if loaded.broken {
        eprintln!("agent-indicator: config.toml has syntax errors; using defaults");
    }
    loaded
}

fn finish_config_write(res: Result<(), String>, cfg: &mut config::Loaded, entries: &mut [Entry]) {
    match res {
        Ok(()) => {
            *cfg = load_config();
            apply_config(cfg, entries);
        }
        Err(err) => {
            eprintln!("agent-indicator: failed to write config.toml: {err}");
            let msg = format!("設定ファイルに書き込めません: {err}");
            if !cfg.problems.contains(&msg) {
                cfg.problems.push(msg);
            }
            entries.iter().for_each(|e| refresh_tray(e, cfg));
        }
    }
}

fn parse_show_menu_id(id: &str) -> Option<(Agent, config::Show)> {
    let rest = id.strip_prefix("show:")?;
    let (key, mode) = rest.split_once(':')?;
    let agent = Agent::ALL.into_iter().find(|a| a.key() == key)?;
    let show = match mode {
        "auto" => config::Show::Auto,
        "always" => config::Show::Always,
        "hidden" => config::Show::Hidden,
        _ => return None,
    };
    Some((agent, show))
}

/// Reloads config.toml if its bytes changed, updating worker pause state, visibility and icons.
fn reload_if_changed(cfg: &mut config::Loaded, entries: &mut [Entry]) -> bool {
    if !cfg.changed() {
        return false;
    }
    *cfg = load_config();
    apply_config(cfg, entries);
    true
}

fn sync_paused(entries: &[Entry], cfg: &config::Config) {
    for e in entries {
        let hidden = cfg.show(e.agent) == config::Show::Hidden;
        let was_paused = e.paused.swap(hidden, Ordering::AcqRel);
        if was_paused && !hidden {
            let _ = e.refresh.send(());
        }
    }
}

fn apply_config(cfg: &config::Loaded, entries: &mut [Entry]) {
    sync_paused(entries, &cfg.config);
    apply_visibility(entries, cfg);
    for e in entries.iter() {
        refresh_tray(e, cfg);
    }
}

/// Polls one agent forever, posting results to the UI thread.
fn worker(agent: Agent, proxy: EventLoopProxy<UserEvent>, refresh: Receiver<()>, paused: Arc<AtomicBool>) {
    let mut failures: u32 = 0;
    loop {
        while paused.load(Ordering::Acquire) {
            if refresh.recv().is_err() {
                return;
            }
            while refresh.try_recv().is_ok() {}
        }
        let result = providers::fetch(agent);
        let delay = match &result {
            Ok(s) => {
                failures = 0;
                let until_reset = s
                    .next_reset()
                    .and_then(|r| (r - Utc::now()).to_std().ok())
                    .map(|d| d + RESET_GRACE);
                until_reset.map_or(BASE_INTERVAL, |d| d.min(BASE_INTERVAL)).max(MIN_INTERVAL)
            }
            Err(FetchError::Auth(_) | FetchError::NotInstalled) => AUTH_INTERVAL,
            Err(FetchError::RateLimited) => RATE_LIMIT_INTERVAL,
            Err(FetchError::Other(_)) => {
                failures = failures.saturating_add(1);
                (MIN_INTERVAL * 2u32.saturating_pow(failures.min(6) - 1)).min(MAX_BACKOFF)
            }
        };
        // Nobody is looking while the user is away: poll rarely, and fetch as soon as they return.
        let away = idle_secs().is_some_and(|s| s >= IDLE_AFTER.as_secs());
        let delay = if away { delay.max(IDLE_INTERVAL) } else { delay };
        if proxy.send_event(UserEvent::Update(agent, result)).is_err() {
            return;
        }
        if !wait(delay, &refresh, away) {
            return;
        }
    }
}

/// Milliseconds since boot, including time spent in sleep/hibernate, immune to clock changes.
#[cfg(windows)]
fn tick_ms() -> u64 {
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }
}

#[cfg(unix)]
fn tick_ms() -> u64 {
    #[cfg(target_os = "linux")]
    const CLOCK: libc::clockid_t = libc::CLOCK_BOOTTIME;
    #[cfg(not(target_os = "linux"))]
    const CLOCK: libc::clockid_t = libc::CLOCK_MONOTONIC;
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // CLOCK_BOOTTIME keeps counting during suspend, like GetTickCount64.
    unsafe { libc::clock_gettime(CLOCK, &mut ts) };
    ts.tv_sec as u64 * 1000 + ts.tv_nsec as u64 / 1_000_000
}

/// Seconds since the last keyboard/mouse input in this session.
#[cfg(windows)]
fn idle_secs() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut lii = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // Both are 32-bit tick counts, so wrapping_sub stays correct across the 49.7-day wrap.
    unsafe { (GetLastInputInfo(&mut lii) != 0).then(|| GetTickCount().wrapping_sub(lii.dwTime) as u64 / 1000) }
}

/// Linux has no portable idle API (X11 and each Wayland compositor differ): never "away".
#[cfg(not(windows))]
fn idle_secs() -> Option<u64> {
    None
}

/// Waits `delay` counting sleep time. With `wake_on_input`, returns early once the user is
/// active again. Returns false when the app is exiting.
fn wait(delay: Duration, refresh: &Receiver<()>, wake_on_input: bool) -> bool {
    let deadline = tick_ms() + delay.as_millis() as u64;
    loop {
        let now = tick_ms();
        if now >= deadline {
            return true;
        }
        let step = Duration::from_millis(deadline - now).min(Duration::from_secs(60));
        match refresh.recv_timeout(step) {
            Ok(()) => {
                while refresh.try_recv().is_ok() {}
                return true;
            }
            Err(RecvTimeoutError::Disconnected) => return false,
            Err(RecvTimeoutError::Timeout) => {
                let slept = Duration::from_millis(tick_ms().saturating_sub(now));
                if slept > step + Duration::from_secs(90) {
                    // Resumed from sleep: give the network a moment, then fetch.
                    std::thread::sleep(RESUME_DELAY);
                    return true;
                }
                if wake_on_input && idle_secs().is_some_and(|s| s < 60) {
                    return true;
                }
            }
        }
    }
}

fn not_installed(e: &Entry) -> bool {
    matches!(e.error, Some(FetchError::NotInstalled))
}

fn reported(e: &Entry) -> bool {
    e.last.is_some() || e.error.is_some()
}

/// True when an entry configured as Hidden is shown anyway as the all-hidden fallback icon.
fn hidden_fallback(e: &Entry, cfg: &config::Config) -> bool {
    e.shown && cfg.show(e.agent) == config::Show::Hidden
}

/// Per-entry visibility before the "keep at least one icon" fallback.
fn should_show(e: &Entry, cfg: &config::Config) -> bool {
    match cfg.show(e.agent) {
        config::Show::Hidden => false,
        config::Show::Always => reported(e),
        config::Show::Auto => {
            !not_installed(e) && (e.error.is_some() || e.last.as_ref().is_some_and(|s| !s.windows.is_empty()))
        }
    }
}

/// Per-entry visibility. Once every non-hidden agent has reported, at least one icon always
/// stays (preferring an installed non-hidden agent, then any non-hidden agent, then the first
/// entry when all are hidden) so the menu — refresh, settings, autostart, quit — is reachable.
fn visibility(entries: &[Entry], cfg: &config::Config) -> Vec<bool> {
    let is_active = |e: &Entry| cfg.show(e.agent) != config::Show::Hidden;
    let mut v: Vec<bool> = entries.iter().map(|e| should_show(e, cfg)).collect();
    let all_reported = entries.iter().filter(|e| is_active(e)).all(reported);
    if all_reported
        && !v.contains(&true)
        && let Some(i) = entries
            .iter()
            .position(|e| is_active(e) && !not_installed(e))
            .or_else(|| entries.iter().position(is_active))
            .or((!v.is_empty()).then_some(0))
    {
        v[i] = true;
    }
    v
}

/// Applies `visibility` to every tray icon and updates or hides the open flyout.
/// Returns true if any tray icon was newly created.
fn apply_visibility(entries: &mut [Entry], cfg: &config::Loaded) -> bool {
    let mut created = false;
    let vis = visibility(entries, &cfg.config);
    for (e, show) in entries.iter_mut().zip(vis) {
        created |= set_shown(e, show, cfg);
        if flyout::shown_agent() == Some(e.agent) {
            if show {
                flyout::update(flyout_content(e, &cfg.config));
            } else {
                flyout::hide();
            }
        }
    }
    if created && cfg!(windows) {
        // Explorer creates the per-icon settings shortly after the icon appears.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(3));
            startup::promote_tray_icons();
        });
    }
    created
}

/// Shows or hides the entry's icon. Returns true if the icon was created now.
///
/// Windows removes a hidden icon from the tray (NIM_DELETE) but keeps the object, so the
/// user's per-icon taskbar setting survives. A StatusNotifierItem marked "Passive" stays
/// listed (KDE shows it under hidden items), so on Linux the icon is dropped, which
/// unregisters it, and built again when it is needed.
fn set_shown(e: &mut Entry, show: bool, cfg: &config::Loaded) -> bool {
    if cfg!(windows) && e.tray.is_some() {
        if e.shown != show {
            e.shown = show;
            if show {
                // Refresh before revealing so an old icon never flashes on screen.
                refresh_tray(e, cfg);
            }
            if let Some(tray) = &e.tray {
                let _ = tray.set_visible(show);
            }
        }
        return false;
    }
    if !show {
        e.tray = None;
        e.shown = false;
        return false;
    }
    // Set shown before ensure_tray so fill_menu sees the fallback state on initial creation.
    e.shown = true;
    let created = ensure_tray(e, cfg);
    e.shown = e.tray.is_some();
    created
}

/// Creates the tray icon if it does not exist yet (creation can fail at logon while Explorer
/// is still starting; every later update retries). Returns true if it was created now.
fn ensure_tray(e: &mut Entry, cfg: &config::Loaded) -> bool {
    if e.tray.is_some() {
        return false;
    }
    fill_menu(e, cfg);
    e.tray = TrayIconBuilder::new()
        .with_id(e.agent.key())
        .with_icon(make_icon(e, &cfg.config))
        .with_menu_on_left_click(false)
        .with_menu(Box::new(e.menu.clone()))
        .build()
        .map_err(|err| eprintln!("agent-indicator: tray icon for {} failed: {err}", e.agent.key()))
        .ok();
    if let Some(tray) = &e.tray {
        set_tooltip(tray, e);
    }
    e.tray.is_some()
}

/// The menu is rebuilt first. On Linux every icon's menu watcher takes change notices from
/// one shared channel, so another icon may consume this menu's; the set_icon that follows
/// makes the tray re-read and publish this icon's menu regardless.
fn refresh_tray(e: &Entry, cfg: &config::Loaded) {
    let Some(tray) = &e.tray else { return };
    fill_menu(e, cfg);
    let _ = tray.set_icon(Some(make_icon(e, &cfg.config)));
    set_tooltip(tray, e);
}

/// Linux has no hover flyout, so trays that show tooltips (KDE, waybar) get a summary: the
/// title as its heading and one line per window. Windows sets none: it would cover the flyout.
#[cfg(windows)]
fn set_tooltip(_: &TrayIcon, _: &Entry) {}

#[cfg(not(windows))]
fn set_tooltip(tray: &TrayIcon, e: &Entry) {
    tray.set_title(Some(plain(&title(e))));
    let _ = tray.set_tooltip(Some(tooltip(e)));
}

#[cfg(not(windows))]
fn tooltip(e: &Entry) -> String {
    let mut lines = Vec::new();
    if let Some(s) = &e.last {
        lines.extend(s.windows.iter().map(|w| match w.resets_at {
            Some(t) if depleted(w) => format!("{} 使い切り {}", w.label, recovery(t)),
            Some(t) => format!("{} {}%（{}）", w.label, model::pct(w.remaining), fmt_countdown(t)),
            None => format!("{} {}%", w.label, model::pct(w.remaining)),
        }));
        if s.windows.is_empty() {
            lines.push("使用中の枠なし".into());
        }
        lines.extend(s.credits.iter().map(|c| format!("{} {}", c.label, c.value)));
    }
    if let Some(err) = &e.error {
        lines.push(format!("⚠ {}", err.message()));
    }
    plain(&lines.join("\n"))
}

/// Trays may read tooltip text as markup (KDE as rich text) and error messages can contain
/// anything, so markup characters become look-alikes; an escape would show up literally in
/// trays that take plain text.
#[cfg(not(windows))]
fn plain(s: &str) -> String {
    s.replace('&', "＆").replace('<', "‹").replace('>', "›")
}

/// Hover shows the expanded indicator, left click pins it, right click (menu) closes it.
fn on_tray_event(entries: &[Entry], ev: TrayIconEvent, cfg: &config::Config) {
    let find = |id: &tray_icon::TrayIconId| entries.iter().find(|e| e.agent.key() == id.0);
    match ev {
        TrayIconEvent::Enter { id, rect, .. } | TrayIconEvent::Move { id, rect, .. } => {
            if let Some(e) = find(&id)
                && flyout::shown_agent() != Some(e.agent)
            {
                flyout::hover(to_rect(rect), flyout_content(e, cfg));
            }
        }
        TrayIconEvent::Click { id, rect, button, button_state: MouseButtonState::Up, .. } => match button {
            MouseButton::Left => {
                if let Some(e) = find(&id) {
                    flyout::click(to_rect(rect), flyout_content(e, cfg));
                }
            }
            _ => flyout::hide(),
        },
        _ => {}
    }
}

fn to_rect(r: tray_icon::Rect) -> Anchor {
    let (x, y) = (r.position.x.round() as i32, r.position.y.round() as i32);
    Anchor { left: x, top: y, right: x + r.size.width as i32, bottom: y + r.size.height as i32 }
}

/// "5h" -> "5時間枠", "Gemini 週" -> "Gemini 週間枠".
fn long_label(label: &str) -> String {
    if let Some(p) = label.strip_suffix('週') {
        format!("{p}週間枠")
    } else if let Some(p) = label.strip_suffix('h').filter(|p| p.ends_with(|c: char| c.is_ascii_digit())) {
        format!("{p}時間枠")
    } else {
        format!("{label}枠")
    }
}

/// Treated as used up: nothing usable is left until the reset.
fn depleted(w: &model::Window) -> bool {
    w.remaining < 1.0
}

/// "あと2h13mで回復（07:20）"
fn recovery(t: DateTime<Utc>) -> String {
    format!("{}で回復（{}）", fmt_countdown(t), fmt_reset(t))
}

fn flyout_content(e: &Entry, cfg: &config::Config) -> flyout::Content {
    let rows: Vec<flyout::Row> = e
        .last
        .iter()
        .flat_map(|s| &s.windows)
        .map(|w| flyout::Row {
            label: long_label(&w.label),
            remaining: w.remaining,
            detail: match w.resets_at {
                Some(t) if depleted(w) => format!("使い切り・{}", recovery(t)),
                Some(t) => format!("リセット {}（{}）", fmt_reset(t), fmt_countdown(t)),
                None => "リセット時刻不明".into(),
            },
        })
        .collect();
    let credits = e.last.as_ref().map_or_else(Vec::new, |s| s.credits.clone());
    let updated = e.last.as_ref().map(|s| s.fetched_at.format("%H:%M").to_string());
    let fallback = hidden_fallback(e, cfg);
    let footer = if fallback {
        "すべてのエージェントが非表示の設定です".into()
    } else {
        match (&e.error, &updated) {
            (Some(err), Some(t)) => format!("⚠ {}（前回 {t}）", err.message()),
            (Some(err), None) => format!("⚠ {}", err.message()),
            (None, Some(t)) if rows.is_empty() => format!("使用中の枠はありません　・更新 {t}"),
            (None, Some(t)) if cfg!(windows) => format!("更新 {t}　・右クリックでメニュー"),
            (None, Some(t)) => format!("更新 {t}"),
            (None, None) => "取得中…".into(),
        }
    };
    flyout::Content {
        agent: e.agent,
        title: title(e),
        rows,
        credits,
        footer,
        warn: !fallback && e.error.is_some(),
        stale: e.error.is_some(),
        palette: cfg.palette,
    }
}

fn make_icon(e: &Entry, cfg: &config::Config) -> Icon {
    let rgba = icon::render(e.agent, e.last.as_ref(), e.error.is_some(), &cfg.palette, cfg.style);
    Icon::from_rgba(rgba, icon::SIZE, icon::SIZE).expect("valid icon buffer")
}

fn title(e: &Entry) -> String {
    match e.last.as_ref().and_then(|s| s.plan.as_deref()) {
        Some(plan) => format!("{} ({plan})", e.agent.name()),
        None => e.agent.name().to_string(),
    }
}

fn fmt_reset(t: DateTime<Utc>) -> String {
    let local = t.with_timezone(&Local);
    if local.date_naive() == Local::now().date_naive() {
        local.format("%H:%M").to_string()
    } else {
        local.format("%m/%d %H:%M").to_string()
    }
}

fn fmt_countdown(t: DateTime<Utc>) -> String {
    let mins = (t - Utc::now()).num_minutes().max(0);
    let (d, h, m) = (mins / 1440, mins % 1440 / 60, mins % 60);
    if d > 0 {
        format!("あと{d}日{h}h")
    } else if h > 0 {
        format!("あと{h}h{m:02}m")
    } else {
        format!("あと{m}m")
    }
}

fn fill_menu(e: &Entry, cfg: &config::Loaded) {
    let menu = &e.menu;
    while menu.remove_at(0).is_some() {}
    let info = |text: String| MenuItem::new(text, false, None);
    let _ = menu.append(&info(title(e)));
    if hidden_fallback(e, &cfg.config) {
        let _ = menu.append(&info("すべてのエージェントが非表示の設定です".into()));
    }
    for p in cfg.problems.iter().take(3) {
        let _ = menu.append(&info(format!("⚠ {p}")));
    }
    #[cfg(not(windows))]
    {
        let id = format!("details:{}", e.agent.key());
        let _ = menu.append(&MenuItem::with_id(id, "詳細を表示", true, None));
    }
    if let Some(err) = &e.error {
        let _ = menu.append(&info(format!("⚠ {}", err.message())));
    }
    if let Some(s) = &e.last {
        for w in s.windows.iter().filter(|w| depleted(w)) {
            if let Some(t) = w.resets_at {
                let _ = menu.append(&info(format!("⛔ {} 使い切り — {}", long_label(&w.label), recovery(t))));
            }
        }
        for w in &s.windows {
            let reset = match w.resets_at {
                Some(t) => format!("  ・リセット {}（{}）", fmt_reset(t), fmt_countdown(t)),
                None => String::new(),
            };
            let _ = menu.append(&info(format!("{}  残り {}%{reset}", w.label, model::pct(w.remaining))));
        }
        if s.windows.is_empty() {
            let _ = menu.append(&info("使用中の枠はありません".into()));
        }
        for c in &s.credits {
            let _ = menu.append(&info(format!("{}: {}", c.label, c.value)));
        }
        let _ = menu.append(&info(format!("更新: {}", s.fetched_at.format("%H:%M"))));
    }
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&MenuItem::with_id("refresh", "今すぐ更新", true, None));
    let editable = !cfg.broken && !cfg.read_only;
    let style_menu = Submenu::new("表示スタイル", editable);
    let _ = style_menu.append(&CheckMenuItem::with_id(
        "style:rings",
        "二重リング",
        editable,
        cfg.config.style == config::Style::Rings,
        None,
    ));
    let _ = style_menu.append(&CheckMenuItem::with_id(
        "style:split",
        "上下半円",
        editable,
        cfg.config.style == config::Style::Split,
        None,
    ));
    let _ = menu.append(&style_menu);
    let agents_menu = Submenu::new("表示するエージェント", editable);
    for agent in Agent::ALL {
        let sub = Submenu::new(agent.name(), editable);
        let current = cfg.config.show(agent);
        for (mode, label, show) in [
            ("auto", "自動（使用中のみ）", config::Show::Auto),
            ("always", "常に表示", config::Show::Always),
            ("hidden", "表示しない", config::Show::Hidden),
        ] {
            let id = format!("show:{}:{mode}", agent.key());
            let _ = sub.append(&CheckMenuItem::with_id(id, label, editable, current == show, None));
        }
        let _ = agents_menu.append(&sub);
    }
    let _ = menu.append(&agents_menu);
    if cfg.broken {
        let _ = menu.append(&info("（設定ファイルを修正するまで変更できません）".into()));
    } else if cfg.read_only {
        let _ = menu.append(&info("（home-manager で管理中）".into()));
    }
    let _ = menu.append(&MenuItem::with_id("open_config", "設定ファイルを開く", true, None));
    if startup::managed_by_systemd() {
        let _ = menu.append(&info("自動起動: systemd で管理中".into()));
    } else {
        let _ = menu.append(&CheckMenuItem::with_id(
            "startup",
            if cfg!(windows) { "Windows 起動時に開始" } else { "ログイン時に開始" },
            true,
            startup::is_enabled(),
            None,
        ));
    }
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&info(concat!("agent-indicator v", env!("CARGO_PKG_VERSION")).into()));
    let _ = menu.append(&MenuItem::with_id("quit", "終了", true, None));
}

#[cfg(windows)]
fn acquire_single_instance() -> bool {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name: Vec<u16> = "Local\\AgentIndicatorSingleton\0".encode_utf16().collect();
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        // The handle is intentionally kept open for the life of the process.
        !h.is_null() && GetLastError() != ERROR_ALREADY_EXISTS
    }
}

/// Holds an exclusive lock on $XDG_RUNTIME_DIR/agent-indicator.lock for the process lifetime.
#[cfg(unix)]
fn acquire_single_instance() -> bool {
    use std::os::fd::AsRawFd;
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(format!("agent-indicator-{}.lock", unsafe { libc::geteuid() })))
    else {
        return true; // cannot lock: run anyway rather than not at all
    };
    let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;
    if locked {
        std::mem::forget(file); // keep the lock until exit
    }
    locked
}

/// `agent-indicator --once`: fetch every agent once and print the result (debug aid).
fn print_once() {
    // Release builds use the GUI subsystem and have no console of their own.
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
    let cfg = load_config();
    for agent in Agent::ALL {
        let show = match cfg.config.show(agent) {
            config::Show::Auto => "自動",
            config::Show::Always => "常に表示",
            config::Show::Hidden => "表示しない",
        };
        match providers::fetch(agent) {
            Ok(s) => {
                println!("{} [表示: {show}] plan={:?}", agent.name(), s.plan);
                for w in &s.windows {
                    let reset = w.resets_at.map(fmt_reset).unwrap_or_else(|| "-".into());
                    println!("  {:<14} {:?}  残り {:>5.1}%  reset {reset}", w.label, w.kind, w.remaining);
                }
                for c in &s.credits {
                    println!("  {}: {}", c.label, c.value);
                }
            }
            Err(e) => println!("{} [表示: {show}]: {}", agent.name(), e.message()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(agent: Agent, last: Option<Snapshot>, error: Option<FetchError>) -> Entry {
        let (tx, _rx) = mpsc::channel();
        Entry {
            agent,
            tray: None,
            menu: Menu::new(),
            last,
            error,
            shown: false,
            refresh: tx,
            paused: Arc::new(AtomicBool::new(false)),
        }
    }

    fn unused() -> Option<Snapshot> {
        Some(Snapshot::new(None, vec![]))
    }

    fn used() -> Option<Snapshot> {
        Some(Snapshot::new(
            None,
            vec![model::Window {
                label: "5h".into(),
                kind: model::Kind::FiveHour,
                remaining: 50.0,
                resets_at: None,
            }],
        ))
    }

    fn cfg_agents(agents: [config::Show; 3]) -> config::Config {
        config::Config { agents, ..config::Config::default() }
    }

    #[test]
    fn depleted_window_shows_recovery_time() {
        let reset = Utc::now() + chrono::Duration::minutes(133);
        let w = |remaining| model::Window {
            label: "5h".into(),
            kind: model::Kind::FiveHour,
            remaining,
            resets_at: Some(reset),
        };
        let e = entry(Agent::Claude, Some(Snapshot::new(None, vec![w(0.0), w(40.0)])), None);
        let rows = flyout_content(&e, &config::Config::default()).rows;
        assert!(rows[0].detail.starts_with("使い切り・あと2h1"), "{}", rows[0].detail);
        assert!(rows[0].detail.contains("で回復（"));
        assert!(rows[1].detail.starts_with("リセット "));
    }

    #[cfg(not(windows))]
    #[test]
    fn tooltip_has_one_line_per_window_and_no_markup() {
        let w = model::Window { label: "5h".into(), kind: model::Kind::FiveHour, remaining: 72.6, resets_at: None };
        let err = FetchError::Other("<b>x</b> & y".into());
        let e = entry(Agent::Claude, Some(Snapshot::new(None, vec![w])), Some(err));
        assert_eq!(tooltip(&e), "5h 72%\n⚠ エラー: ‹b›x‹/b› ＆ y");
    }

    #[cfg(not(windows))]
    #[test]
    fn tooltip_includes_credits() {
        let w = model::Window { label: "5h".into(), kind: model::Kind::FiveHour, remaining: 72.6, resets_at: None };
        let mut s = Snapshot::new(None, vec![w]);
        s.credits.push(model::Credit { label: "クレジット".into(), value: "10 & <5>".into() });
        let e = entry(Agent::Codex, Some(s), None);
        assert_eq!(tooltip(&e), "5h 72%\nクレジット 10 ＆ ‹5›");
    }

    #[test]
    fn flyout_content_includes_credits() {
        let mut s = Snapshot::new(None, vec![]);
        s.credits.push(model::Credit { label: "クレジット".into(), value: "無制限".into() });
        let e = entry(Agent::Codex, Some(s), None);
        assert_eq!(
            flyout_content(&e, &config::Config::default()).credits,
            vec![model::Credit { label: "クレジット".into(), value: "無制限".into() }]
        );
    }

    #[test]
    fn codex_only_keeps_one_icon() {
        let es = [
            entry(Agent::Codex, unused(), None),
            entry(Agent::Claude, None, Some(FetchError::NotInstalled)),
            entry(Agent::Antigravity, None, Some(FetchError::NotInstalled)),
        ];
        assert_eq!(visibility(&es, &config::Config::default()), [true, false, false]);
    }

    #[test]
    fn errors_show_but_not_installed_hides() {
        let es = [
            entry(Agent::Codex, None, Some(FetchError::Auth("x".into()))),
            entry(Agent::Claude, None, Some(FetchError::NotInstalled)),
            entry(Agent::Antigravity, unused(), None),
        ];
        assert_eq!(visibility(&es, &config::Config::default()), [true, false, false]);
    }

    #[test]
    fn no_fallback_until_all_reported() {
        let es = [
            entry(Agent::Codex, unused(), None),
            entry(Agent::Claude, None, None),
            entry(Agent::Antigravity, None, Some(FetchError::NotInstalled)),
        ];
        assert_eq!(visibility(&es, &config::Config::default()), [false, false, false]);
    }

    #[test]
    fn nothing_installed_still_shows_one() {
        let es = [
            entry(Agent::Codex, None, Some(FetchError::NotInstalled)),
            entry(Agent::Claude, None, Some(FetchError::NotInstalled)),
            entry(Agent::Antigravity, None, Some(FetchError::NotInstalled)),
        ];
        assert_eq!(visibility(&es, &config::Config::default()), [true, false, false]);
    }

    #[test]
    fn hidden_mixed_with_auto() {
        let cfg = cfg_agents([config::Show::Hidden, config::Show::Auto, config::Show::Auto]);
        let es = [
            entry(Agent::Codex, None, None),
            entry(Agent::Claude, used(), None),
            entry(Agent::Antigravity, None, Some(FetchError::NotInstalled)),
        ];
        assert_eq!(visibility(&es, &cfg), [false, true, false]);
    }

    #[test]
    fn fallback_ignores_unreported_hidden() {
        let cfg = cfg_agents([config::Show::Hidden, config::Show::Auto, config::Show::Auto]);
        let es = [
            entry(Agent::Codex, None, None),
            entry(Agent::Claude, unused(), None),
            entry(Agent::Antigravity, None, Some(FetchError::NotInstalled)),
        ];
        assert_eq!(visibility(&es, &cfg), [false, true, false]);
    }

    #[test]
    fn all_hidden_falls_back_to_first() {
        let cfg = cfg_agents([config::Show::Hidden; 3]);
        let es = [
            entry(Agent::Codex, None, None),
            entry(Agent::Claude, None, None),
            entry(Agent::Antigravity, None, None),
        ];
        assert_eq!(visibility(&es, &cfg), [true, false, false]);
    }

    #[test]
    fn always_shows_once_reported() {
        let cfg = cfg_agents([config::Show::Always; 3]);
        let es = [
            entry(Agent::Codex, unused(), None),
            entry(Agent::Claude, None, Some(FetchError::NotInstalled)),
            entry(Agent::Antigravity, None, None),
        ];
        assert_eq!(visibility(&es, &cfg), [true, true, false]);
    }

    #[test]
    fn hidden_fallback_flyout_footer() {
        let cfg = cfg_agents([config::Show::Hidden; 3]);
        let mut e = entry(Agent::Codex, None, None);
        e.shown = true;
        let content = flyout_content(&e, &cfg);
        assert_eq!(content.footer, "すべてのエージェントが非表示の設定です");
        assert!(!content.warn);
    }

    #[test]
    fn parse_show_menu_ids() {
        assert_eq!(parse_show_menu_id("show:codex:auto"), Some((Agent::Codex, config::Show::Auto)));
        assert_eq!(parse_show_menu_id("show:claude:always"), Some((Agent::Claude, config::Show::Always)));
        assert_eq!(parse_show_menu_id("show:antigravity:hidden"), Some((Agent::Antigravity, config::Show::Hidden)));
        assert_eq!(parse_show_menu_id("show:unknown:auto"), None);
        assert_eq!(parse_show_menu_id("show:codex:never"), None);
        assert_eq!(parse_show_menu_id("style:rings"), None);
    }
}
