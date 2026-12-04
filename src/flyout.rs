//! Expanded indicator: a borderless popup above the tray icon.
//! Hover shows it while the cursor is on the icon; left click pins it until the user
//! clicks elsewhere, presses Esc, or clicks the icon again.

use std::cell::RefCell;
use std::f64::consts::TAU;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::config::Palette;
use crate::model::{Agent, Credit};

/// Screen rectangle of the tray icon, in physical pixels.
pub type Anchor = RECT;

pub struct Row {
    pub label: String,
    pub remaining: f64,
    pub detail: String,
}

pub struct Content {
    pub agent: Agent,
    pub title: String,
    pub rows: Vec<Row>,
    pub credits: Vec<Credit>,
    pub footer: String,
    pub warn: bool,
    pub stale: bool,
    pub palette: Palette,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Hidden,
    Hover,
    Pinned,
}

struct State {
    hwnd: HWND,
    mode: Mode,
    anchor: RECT,
    content: Option<Content>,
    scale: f64,
    /// When a pinned flyout was closed by losing focus; a click on the icon that caused it
    /// must not immediately reopen it.
    closed_at: Option<(Agent, Instant)>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

const HOVER_TIMER: usize = 1;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_ROUND: i32 = 2;

// Logical layout (96 DPI).
const WIDTH: f64 = 300.0;
const PAD: f64 = 14.0;
const HEADER: f64 = 30.0;
const ROW: f64 = 58.0;
const CREDIT: f64 = 20.0;
const FOOTER: f64 = 26.0;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Creates the hidden popup window. Must be called on the UI thread.
pub fn init() {
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = wide("AgentIndicatorFlyout");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class.as_ptr(),
            wide("Agent Indicator").as_ptr(),
            WS_POPUP,
            0,
            0,
            10,
            10,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        let pref = DWMWCP_ROUND;
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const i32 as *const _, 4);
        STATE.with(|s| {
            *s.borrow_mut() = Some(State {
                hwnd,
                mode: Mode::Hidden,
                anchor: RECT { left: 0, top: 0, right: 0, bottom: 0 },
                content: None,
                scale: 1.0,
                closed_at: None,
            })
        });
    }
}

/// Agent currently shown, if visible.
pub fn shown_agent() -> Option<Agent> {
    STATE.with(|s| {
        let s = s.borrow();
        let s = s.as_ref()?;
        (s.mode != Mode::Hidden).then(|| s.content.as_ref().map(|c| c.agent)).flatten()
    })
}

/// Hover over a tray icon: show without taking focus (a pinned flyout stays as is).
pub fn hover(anchor: RECT, content: Content) {
    let pinned = STATE.with(|s| s.borrow().as_ref().is_some_and(|s| s.mode == Mode::Pinned));
    if !pinned {
        show(anchor, content, Mode::Hover);
    }
}

/// Left click on a tray icon: toggle a pinned flyout.
pub fn click(anchor: RECT, content: Content) {
    let agent = content.agent;
    let (mode, current, just_closed) = STATE.with(|s| {
        let s = s.borrow();
        let Some(s) = s.as_ref() else { return (Mode::Hidden, None, false) };
        let just_closed = s
            .closed_at
            .is_some_and(|(a, t)| a == agent && t.elapsed() < Duration::from_millis(400));
        (s.mode, s.content.as_ref().map(|c| c.agent), just_closed)
    });
    if (mode == Mode::Pinned && current == Some(agent)) || just_closed {
        hide();
    } else {
        show(anchor, content, Mode::Pinned);
    }
}

/// New data arrived: refresh the flyout if it shows this agent.
pub fn update(content: Content) {
    let current = STATE.with(|s| {
        let s = s.borrow();
        let s = s.as_ref()?;
        let same = s.content.as_ref().map(|c| c.agent) == Some(content.agent);
        (s.mode != Mode::Hidden && same).then_some((s.anchor, s.mode))
    });
    if let Some((anchor, mode)) = current {
        show(anchor, content, mode);
    }
}

pub fn hide() {
    let hwnd = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let s = s.as_mut()?;
        s.mode = Mode::Hidden;
        Some(s.hwnd)
    });
    if let Some(hwnd) = hwnd {
        unsafe {
            KillTimer(hwnd, HOVER_TIMER);
            ShowWindow(hwnd, SW_HIDE);
        }
    }
}

fn show(anchor: RECT, content: Content, mode: Mode) {
    let Some(hwnd) = STATE.with(|s| s.borrow().as_ref().map(|s| s.hwnd)) else { return };
    unsafe {
        let center = POINT { x: (anchor.left + anchor.right) / 2, y: (anchor.top + anchor.bottom) / 2 };
        let mon = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
        let (mut dx, mut dy) = (96u32, 96u32);
        GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let scale = dx as f64 / 96.0;
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        let (work, monr) = (mi.rcWork, mi.rcMonitor);

        let (w, h) = size(&content, scale);
        let gap = (8.0 * scale) as i32;
        let x = (center.x - w / 2).clamp(work.left + gap, (work.right - w - gap).max(work.left + gap));
        let y = if center.y > (monr.top + monr.bottom) / 2 {
            anchor.top.min(work.bottom) - h - gap
        } else {
            anchor.bottom.max(work.top) + gap
        };

        STATE.with(|s| {
            if let Some(s) = s.borrow_mut().as_mut() {
                s.mode = mode;
                s.anchor = anchor;
                s.content = Some(content);
                s.scale = scale;
                s.closed_at = None;
            }
        });

        // Only a pinned flyout may take focus (so it can close when focus moves away).
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let ex = if mode == Mode::Pinned { ex & !(WS_EX_NOACTIVATE as isize) } else { ex | WS_EX_NOACTIVATE as isize };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);

        let flags = if mode == Mode::Pinned { SWP_SHOWWINDOW } else { SWP_SHOWWINDOW | SWP_NOACTIVATE };
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, flags);
        InvalidateRect(hwnd, std::ptr::null(), 0);
        if mode == Mode::Pinned {
            KillTimer(hwnd, HOVER_TIMER);
            SetForegroundWindow(hwnd);
        } else {
            SetTimer(hwnd, HOVER_TIMER, 120, None);
        }
    }
}

fn size(c: &Content, scale: f64) -> (i32, i32) {
    let h = PAD * 2.0 + HEADER + ROW * c.rows.len() as f64 + CREDIT * c.credits.len() as f64 + FOOTER;
    ((WIDTH * scale).round() as i32, (h * scale).round() as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                STATE.with(|s| {
                    if let Some(s) = s.borrow().as_ref()
                        && let Some(c) = &s.content {
                            let mut rc: RECT = std::mem::zeroed();
                            GetClientRect(hwnd, &mut rc);
                            paint(hdc, rc.right, rc.bottom, c, s.scale);
                        }
                });
                EndPaint(hwnd, &ps);
                0
            }
            WM_TIMER if wp == HOVER_TIMER => {
                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                let outside = STATE.with(|s| {
                    s.borrow().as_ref().is_some_and(|s| {
                        let a = s.anchor;
                        s.mode == Mode::Hover
                            && !(pt.x >= a.left - 2 && pt.x <= a.right + 2 && pt.y >= a.top - 2 && pt.y <= a.bottom + 2)
                    })
                });
                if outside {
                    hide();
                }
                0
            }
            WM_ACTIVATE if (wp & 0xFFFF) as u32 == WA_INACTIVE => {
                let agent = STATE.with(|s| {
                    s.borrow()
                        .as_ref()
                        .filter(|s| s.mode == Mode::Pinned)
                        .and_then(|s| s.content.as_ref().map(|c| c.agent))
                });
                if let Some(agent) = agent {
                    hide();
                    STATE.with(|s| {
                        if let Some(s) = s.borrow_mut().as_mut() {
                            s.closed_at = Some((agent, Instant::now()));
                        }
                    });
                }
                0
            }
            WM_KEYDOWN if wp == VK_ESCAPE as usize => {
                hide();
                0
            }
            WM_MOUSEACTIVATE => {
                let pinned = STATE.with(|s| s.borrow().as_ref().is_some_and(|s| s.mode == Mode::Pinned));
                if pinned { MA_ACTIVATE as LRESULT } else { MA_NOACTIVATE as LRESULT }
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

// ---------- painting ----------

struct Theme {
    bg: [u8; 3],
    text: [u8; 3],
    sub: [u8; 3],
    track: [u8; 3],
    warn: [u8; 3],
}

fn theme() -> Theme {
    let light = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("SystemUsesLightTheme"))
        .is_ok_and(|v| v != 0);
    if light {
        Theme { bg: [249, 249, 249], text: [26, 26, 26], sub: [96, 96, 96], track: [222, 222, 222], warn: [196, 43, 28] }
    } else {
        Theme { bg: [36, 36, 36], text: [240, 240, 240], sub: [168, 168, 168], track: [72, 72, 72], warn: [255, 153, 102] }
    }
}

/// BGRA top-down pixel buffer of a DIB section.
struct Canvas<'a> {
    px: &'a mut [u8],
    w: i32,
    h: i32,
}

impl Canvas<'_> {
    fn fill(&mut self, c: [u8; 3]) {
        for p in self.px.as_chunks_mut::<4>().0 {
            p.copy_from_slice(&[c[2], c[1], c[0], 255]);
        }
    }

    /// Anti-aliased ring (inner = 0 gives a disc). `frac` of it from 12 o'clock is `fill`.
    #[allow(clippy::too_many_arguments)]
    fn ring(&mut self, cx: f64, cy: f64, outer: f64, inner: f64, frac: f64, fill: [u8; 3], track: [u8; 3]) {
        const SS: i32 = 4;
        let (x0, x1) = (((cx - outer).floor() as i32).max(0), ((cx + outer).ceil() as i32).min(self.w - 1));
        let (y0, y1) = (((cy - outer).floor() as i32).max(0), ((cy + outer).ceil() as i32).min(self.h - 1));
        for py in y0..=y1 {
            for px in x0..=x1 {
                let (mut acc, mut n) = ([0f64; 3], 0);
                for sy in 0..SS {
                    for sx in 0..SS {
                        let dx = px as f64 + (sx as f64 + 0.5) / SS as f64 - cx;
                        let dy = py as f64 + (sy as f64 + 0.5) / SS as f64 - cy;
                        let r = (dx * dx + dy * dy).sqrt();
                        if r < inner || r > outer {
                            continue;
                        }
                        let a = dx.atan2(-dy).rem_euclid(TAU) / TAU;
                        let c = if a < frac { fill } else { track };
                        for k in 0..3 {
                            acc[k] += c[k] as f64;
                        }
                        n += 1;
                    }
                }
                if n == 0 {
                    continue;
                }
                let alpha = n as f64 / (SS * SS) as f64;
                let i = ((py * self.w + px) * 4) as usize;
                for k in 0..3 {
                    let src = acc[k] / n as f64;
                    let dst = &mut self.px[i + 2 - k]; // BGRA
                    *dst = (src * alpha + *dst as f64 * (1.0 - alpha)).round() as u8;
                }
            }
        }
    }
}

fn rgb(c: [u8; 3]) -> u32 {
    c[0] as u32 | (c[1] as u32) << 8 | (c[2] as u32) << 16
}

unsafe fn font(px: f64, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(
            -(px.round() as i32),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            wide("Yu Gothic UI").as_ptr(),
        )
    }
}

unsafe fn text(hdc: HDC, s: &str, f: HFONT, color: [u8; 3], rc: RECT, flags: u32) {
    unsafe {
        let mut rc = rc;
        let w: Vec<u16> = s.encode_utf16().collect();
        SelectObject(hdc, f as HGDIOBJ);
        SetTextColor(hdc, rgb(color));
        DrawTextW(hdc, w.as_ptr(), w.len() as i32, &mut rc, flags | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
    }
}

fn r(x: f64, y: f64, w: f64, h: f64, s: f64) -> RECT {
    RECT {
        left: (x * s).round() as i32,
        top: (y * s).round() as i32,
        right: ((x + w) * s).round() as i32,
        bottom: ((y + h) * s).round() as i32,
    }
}

unsafe fn paint(target: HDC, w: i32, h: i32, c: &Content, s: f64) {
    unsafe {
        if w <= 0 || h <= 0 {
            return;
        }
        let th = theme();
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(target, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if dib.is_null() || bits.is_null() {
            return;
        }
        let mem = CreateCompatibleDC(target);
        let old_bmp = SelectObject(mem, dib as HGDIOBJ);

        // 1) Shapes into the pixel buffer.
        {
            let px = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
            let mut cv = Canvas { px, w, h };
            cv.fill(th.bg);
            let dot = c.palette.agent(c.agent);
            let track = c.palette.track.map_or(th.track, |[tr, tg, tb, _]| [tr, tg, tb]);
            cv.ring((PAD + 7.0) * s, (PAD + HEADER / 2.0) * s, 6.0 * s, 0.0, 1.0, dot, track);
            for (i, row) in c.rows.iter().enumerate() {
                let cy = (PAD + HEADER + ROW * i as f64 + ROW / 2.0) * s;
                let cx = (PAD + 22.0) * s;
                let [gr, gg, gb, _] = c.palette.gauge(row.remaining, c.stale);
                cv.ring(cx, cy, 22.0 * s, 17.0 * s, row.remaining / 100.0, [gr, gg, gb], track);
            }
        }
        GdiFlush();

        // 2) Text on top with GDI.
        SetBkMode(mem, TRANSPARENT as i32);
        let f_title = font(15.0 * s, FW_SEMIBOLD as i32);
        let f_label = font(14.0 * s, FW_SEMIBOLD as i32);
        let f_pct = font(12.0 * s, FW_BOLD as i32);
        let f_small = font(12.0 * s, FW_NORMAL as i32);
        let inner_w = WIDTH - PAD * 2.0;
        // Restored before the fonts are deleted: a font still selected into a DC is not freed.
        let old_font = SelectObject(mem, f_title as HGDIOBJ);

        text(mem, &c.title, f_title, th.text, r(PAD + 20.0, PAD, inner_w - 20.0, HEADER, s), DT_LEFT | DT_VCENTER);
        for (i, row) in c.rows.iter().enumerate() {
            let y = PAD + HEADER + ROW * i as f64;
            let pct = crate::model::pct(row.remaining);
            text(mem, &pct, f_pct, th.text, r(PAD, y + ROW / 2.0 - 10.0, 44.0, 20.0, s), DT_CENTER | DT_VCENTER);
            text(mem, &format!("{}  残り {pct}%", row.label), f_label, th.text, r(PAD + 56.0, y + 9.0, inner_w - 56.0, 20.0, s), DT_LEFT | DT_VCENTER);
            text(mem, &row.detail, f_small, th.sub, r(PAD + 56.0, y + 30.0, inner_w - 56.0, 18.0, s), DT_LEFT | DT_VCENTER);
        }
        let cy = PAD + HEADER + ROW * c.rows.len() as f64;
        for (i, credit) in c.credits.iter().enumerate() {
            let y = cy + CREDIT * i as f64;
            text(mem, &format!("{}　{}", credit.label, credit.value), f_small, th.sub, r(PAD, y, inner_w, CREDIT, s), DT_LEFT | DT_VCENTER);
        }
        let fy = cy + CREDIT * c.credits.len() as f64;
        let fcol = if c.warn { th.warn } else { th.sub };
        text(mem, &c.footer, f_small, fcol, r(PAD, fy, inner_w, FOOTER, s), DT_LEFT | DT_VCENTER);

        BitBlt(target, 0, 0, w, h, mem, 0, 0, SRCCOPY);

        SelectObject(mem, old_font);
        SelectObject(mem, old_bmp);
        for f in [f_title, f_label, f_pct, f_small] {
            DeleteObject(f as HGDIOBJ);
        }
        DeleteDC(mem);
        DeleteObject(dib as HGDIOBJ);
    }
}
