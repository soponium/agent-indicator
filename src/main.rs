#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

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

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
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

    let mut entries: Vec<Entry> = Agent::ALL
        .iter()
        .map(|&agent| {
            let (tx, rx) = mpsc::channel();
            let p = proxy.clone();
            std::thread::spawn(move || worker(agent, p, rx));
            Entry { agent, tray: None, menu: Menu::new(), last: None, error: None, shown: false, refresh: tx }
        })
        .collect();

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            // Icons are created on the first result, so agents with no used window never flash up.
            Event::NewEvents(StartCause::Init) => flyout::init(),
            Event::UserEvent(UserEvent::Update(agent, result)) => {
                if let Some(e) = entries.iter_mut().find(|e| e.agent == agent) {
                    match result {
                        Ok(s) => {
                            e.last = Some(s);
                            e.error = None;
                        }
                        Err(err) => e.error = Some(err),
                    }
                    refresh_tray(e);
                }
                let mut created = false;
                let vis = visibility(&entries);
                for (e, show) in entries.iter_mut().zip(vis) {
                    if flyout::shown_agent() == Some(e.agent) {
                        if show { flyout::update(flyout_content(e)) } else { flyout::hide() }
                    }
                    created |= set_shown(e, show);
                }
                #[cfg(not(windows))]
                if std::env::var_os("AGENT_INDICATOR_OPEN_DETAILS").is_some()
                    && flyout::shown_agent().is_none()
                    && let Some(e) = entries.iter().find(|e| e.last.as_ref().is_some_and(|s| !s.windows.is_empty()))
                {
                    flyout::show(flyout_content(e));
                }
                if created && cfg!(windows) {
                    // Explorer creates the per-icon settings shortly after the icon appears.
                    std::thread::spawn(|| {
                        std::thread::sleep(Duration::from_secs(3));
                        startup::promote_tray_icons();
                    });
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
                        flyout::show(flyout_content(e));
                    }
                }
                "refresh" => entries.iter().for_each(|e| {
                    let _ = e.refresh.send(());
                }),
                "startup" => {
                    startup::set_enabled(!startup::is_enabled());
                    entries.iter().for_each(refresh_tray);
                }
                _ => {}
            },
            Event::UserEvent(UserEvent::Tray(ev)) => on_tray_event(&entries, ev),
            Event::UserEvent(UserEvent::Tick) => {
                for e in &entries {
                    if flyout::shown_agent() == Some(e.agent) {
                        flyout::update(flyout_content(e));
                    }
                    // Windows menus are rebuilt only on fetch (a rebuild could disturb an open
                    // menu); the flyout is always fresh there. Linux shows menu + tooltip only.
                    // The menu goes first: see refresh_tray.
                    #[cfg(not(windows))]
                    if let Some(tray) = &e.tray {
                        fill_menu(e);
                        set_tooltip(tray, e);
                    }
                }
            }
            _ => {}
        }
    });
}

/// Polls one agent forever, posting results to the UI thread.
fn worker(agent: Agent, proxy: EventLoopProxy<UserEvent>, refresh: Receiver<()>) {
    let mut failures: u32 = 0;
    loop {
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

/// Hidden when every window is unused or the agent is not installed; other errors stay
/// visible so problems are noticed.
fn should_show(e: &Entry) -> bool {
    if not_installed(e) {
        return false;
    }
    e.error.is_some() || e.last.as_ref().is_some_and(|s| !s.windows.is_empty())
}

/// Per-entry visibility. Once every agent has reported, at least one icon always stays
/// (preferring an installed agent) so the menu — refresh, autostart, quit — is reachable.
fn visibility(entries: &[Entry]) -> Vec<bool> {
    let mut v: Vec<bool> = entries.iter().map(should_show).collect();
    let all_reported = entries.iter().all(|e| e.last.is_some() || e.error.is_some());
    if all_reported && !v.contains(&true)
        && let Some(i) = entries.iter().position(|e| !not_installed(e)).or((!v.is_empty()).then_some(0)) {
            v[i] = true;
        }
    v
}

/// Shows or hides the entry's icon. Returns true if the icon was created now.
///
/// Windows removes a hidden icon from the tray (NIM_DELETE) but keeps the object, so the
/// user's per-icon taskbar setting survives. A StatusNotifierItem marked "Passive" stays
/// listed (KDE shows it under hidden items), so on Linux the icon is dropped, which
/// unregisters it, and built again when it is needed.
fn set_shown(e: &mut Entry, show: bool) -> bool {
    if cfg!(windows)
        && let Some(tray) = &e.tray
    {
        if e.shown != show {
            let _ = tray.set_visible(show);
            e.shown = show;
        }
        return false;
    }
    if !show {
        e.tray = None;
        e.shown = false;
        return false;
    }
    let created = ensure_tray(e);
    e.shown = e.tray.is_some();
    created
}

/// Creates the tray icon if it does not exist yet (creation can fail at logon while Explorer
/// is still starting; every later update retries). Returns true if it was created now.
fn ensure_tray(e: &mut Entry) -> bool {
    if e.tray.is_some() {
        return false;
    }
    fill_menu(e);
    e.tray = TrayIconBuilder::new()
        .with_id(e.agent.key())
        .with_icon(make_icon(e))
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
fn refresh_tray(e: &Entry) {
    let Some(tray) = &e.tray else { return };
    fill_menu(e);
    let _ = tray.set_icon(Some(make_icon(e)));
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
fn on_tray_event(entries: &[Entry], ev: TrayIconEvent) {
    let find = |id: &tray_icon::TrayIconId| entries.iter().find(|e| e.agent.key() == id.0);
    match ev {
        TrayIconEvent::Enter { id, rect, .. } | TrayIconEvent::Move { id, rect, .. } => {
            if let Some(e) = find(&id)
                && flyout::shown_agent() != Some(e.agent) {
                    flyout::hover(to_rect(rect), flyout_content(e));
                }
        }
        TrayIconEvent::Click { id, rect, button, button_state: MouseButtonState::Up, .. } => match button {
            MouseButton::Left => {
                if let Some(e) = find(&id) {
                    flyout::click(to_rect(rect), flyout_content(e));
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

fn flyout_content(e: &Entry) -> flyout::Content {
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
    let updated = e.last.as_ref().map(|s| s.fetched_at.format("%H:%M").to_string());
    let footer = match (&e.error, &updated) {
        (Some(err), Some(t)) => format!("⚠ {}（前回 {t}）", err.message()),
        (Some(err), None) => format!("⚠ {}", err.message()),
        (None, Some(t)) if rows.is_empty() => format!("使用中の枠はありません　・更新 {t}"),
        (None, Some(t)) if cfg!(windows) => format!("更新 {t}　・右クリックでメニュー"),
        (None, Some(t)) => format!("更新 {t}"),
        (None, None) => "取得中…".into(),
    };
    flyout::Content {
        agent: e.agent,
        title: title(e),
        rows,
        footer,
        warn: e.error.is_some(),
        stale: e.error.is_some(),
    }
}

fn make_icon(e: &Entry) -> Icon {
    let rgba = icon::render(e.agent, e.last.as_ref(), e.error.is_some());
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

fn fill_menu(e: &Entry) {
    let menu = &e.menu;
    while menu.remove_at(0).is_some() {}
    let info = |text: String| MenuItem::new(text, false, None);
    let _ = menu.append(&info(title(e)));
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
        let _ = menu.append(&info(format!("更新: {}", s.fetched_at.format("%H:%M"))));
    }
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&MenuItem::with_id("refresh", "今すぐ更新", true, None));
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
    for agent in Agent::ALL {
        match providers::fetch(agent) {
            Ok(s) => {
                println!("{} plan={:?}", agent.name(), s.plan);
                for w in &s.windows {
                    let reset = w.resets_at.map(fmt_reset).unwrap_or_else(|| "-".into());
                    println!("  {:<14} {:?}  残り {:>5.1}%  reset {reset}", w.label, w.kind, w.remaining);
                }
            }
            Err(e) => println!("{}: {}", agent.name(), e.message()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(agent: Agent, last: Option<Snapshot>, error: Option<FetchError>) -> Entry {
        let (tx, _rx) = mpsc::channel();
        Entry { agent, tray: None, menu: Menu::new(), last, error, shown: false, refresh: tx }
    }

    fn unused() -> Option<Snapshot> {
        Some(Snapshot::new(None, vec![]))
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
        let rows = flyout_content(&e).rows;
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

    #[test]
    fn codex_only_keeps_one_icon() {
        let es = [
            entry(Agent::Codex, unused(), None),
            entry(Agent::Claude, None, Some(FetchError::NotInstalled)),
            entry(Agent::Antigravity, None, Some(FetchError::NotInstalled)),
        ];
        assert_eq!(visibility(&es), [true, false, false]);
    }

    #[test]
    fn errors_show_but_not_installed_hides() {
        let es = [
            entry(Agent::Codex, None, Some(FetchError::Auth("x".into()))),
            entry(Agent::Claude, None, Some(FetchError::NotInstalled)),
            entry(Agent::Antigravity, unused(), None),
        ];
        assert_eq!(visibility(&es), [true, false, false]);
    }

    #[test]
    fn no_fallback_until_all_reported() {
        let es = [
            entry(Agent::Codex, unused(), None),
            entry(Agent::Claude, None, None),
            entry(Agent::Antigravity, None, Some(FetchError::NotInstalled)),
        ];
        assert_eq!(visibility(&es), [false, false, false]);
    }

    #[test]
    fn nothing_installed_still_shows_one() {
        let es = [
            entry(Agent::Codex, None, Some(FetchError::NotInstalled)),
            entry(Agent::Claude, None, Some(FetchError::NotInstalled)),
            entry(Agent::Antigravity, None, Some(FetchError::NotInstalled)),
        ];
        assert_eq!(visibility(&es), [true, false, false]);
    }
}
