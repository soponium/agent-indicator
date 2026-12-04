//! Linux expanded indicator: a small GTK window opened by a left click on the icon (trays that
//! call Activate: KDE, waybar, GNOME's AppIndicator extension) or from the tray menu
//! ("詳細を表示"). StatusNotifier trays report no hover or icon position, so unlike Windows it
//! cannot follow the pointer over the icon; it opens at the mouse on X11 and wherever the
//! compositor places it on Wayland. Closes on Esc, the × button, a second click or when it
//! loses focus.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::time::{Duration, Instant};

use gtk::glib::Propagation;
use gtk::prelude::*;

use crate::config::Palette;
use crate::model::{Agent, Credit, pct};

/// Unused on Linux (no icon geometry is reported); kept so main.rs is platform-neutral.
#[allow(dead_code)]
pub struct Anchor {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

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

struct Shown {
    agent: Agent,
    window: gtk::Window,
    body: gtk::Box,
}

thread_local! {
    static STATE: RefCell<Option<Shown>> = const { RefCell::new(None) };
    /// When the window last closed by losing focus. Clicking the tray icon may take the focus
    /// first, and that click must not reopen the window it has just closed.
    static CLOSED_AT: Cell<Option<(Agent, Instant)>> = const { Cell::new(None) };
}

const CSS: &str = "
.agent-indicator { border: 1px solid alpha(currentColor, 0.25); border-radius: 10px; }
.ai-title { font-weight: 600; font-size: 11.5pt; }
.ai-label { font-weight: 600; }
.ai-sub { opacity: 0.7; font-size: 9pt; }
.ai-warn { color: #d08700; font-size: 9pt; }
.agent-indicator.ai-square { border-radius: 0; }
.ai-close { padding: 0 6px; min-height: 0; min-width: 0; }
";

pub fn init() {
    let provider = gtk::CssProvider::new();
    if let (Ok(()), Some(screen)) = (provider.load_from_data(CSS.as_bytes()), gtk::gdk::Screen::default()) {
        gtk::StyleContext::add_provider_for_screen(&screen, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}

pub fn hover(_: Anchor, _: Content) {}

/// Left click on a tray icon: toggle the window for that agent.
pub fn click(_: Anchor, c: Content) {
    let just_closed = CLOSED_AT
        .take()
        .is_some_and(|(a, t)| a == c.agent && t.elapsed() < Duration::from_millis(400));
    if shown_agent() == Some(c.agent) {
        hide();
    } else if !just_closed {
        show(c);
    }
}

pub fn shown_agent() -> Option<Agent> {
    STATE.with(|s| s.borrow().as_ref().map(|x| x.agent))
}

pub fn hide() {
    // Take the state first: closing emits "destroy", whose handler borrows STATE again.
    if let Some(shown) = STATE.with(|s| s.borrow_mut().take()) {
        shown.window.close();
    }
}

pub fn update(c: Content) {
    STATE.with(|s| {
        if let Some(shown) = s.borrow_mut().as_mut() {
            shown.agent = c.agent;
            shown.window.set_title(&c.title);
            fill(&shown.body, &c);
        }
    });
}

pub fn show(c: Content) {
    hide();
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title(&c.title);
    window.set_decorated(false);
    window.set_resizable(false);
    window.set_skip_taskbar_hint(true);
    window.set_skip_pager_hint(true);
    window.set_keep_above(true);
    window.set_type_hint(gtk::gdk::WindowTypeHint::Dialog);
    window.set_position(gtk::WindowPosition::Mouse);
    window.set_default_size(300, -1);
    window.style_context().add_class("agent-indicator");
    // Rounded corners need a translucent visual; without a compositor they would be black.
    if let Some(screen) = WidgetExt::screen(&window)
        && screen.is_composited()
        && let Some(visual) = screen.rgba_visual()
    {
        window.set_visual(Some(&visual));
    } else {
        window.style_context().add_class("ai-square");
    }

    let body = gtk::Box::new(gtk::Orientation::Vertical, 8);
    for set in [gtk::Box::set_margin_top, gtk::Box::set_margin_bottom, gtk::Box::set_margin_start, gtk::Box::set_margin_end] {
        set(&body, 14);
    }
    fill(&body, &c);
    window.add(&body);

    window.connect_key_press_event(|w, ev| {
        if ev.keyval() == gtk::gdk::keys::constants::Escape {
            close_if_current(w);
        }
        Propagation::Proceed
    });
    // Close when focus moves elsewhere, but only after the window really had it: right after
    // mapping, window managers (or none, under Xvfb) may bounce focus once.
    let opened = std::time::Instant::now();
    let had_focus = std::rc::Rc::new(std::cell::Cell::new(false));
    {
        let had_focus = had_focus.clone();
        window.connect_focus_in_event(move |_, _| {
            had_focus.set(true);
            Propagation::Proceed
        });
    }
    let agent = c.agent;
    window.connect_focus_out_event(move |w, _| {
        if had_focus.get() && opened.elapsed() > Duration::from_millis(500) {
            CLOSED_AT.set(Some((agent, Instant::now())));
            close_if_current(w);
        }
        Propagation::Proceed
    });
    window.connect_destroy(|w| {
        STATE.with(|s| {
            let mut s = s.borrow_mut();
            if s.as_ref().is_some_and(|x| &x.window == w) {
                *s = None;
            }
        });
    });

    window.show_all();
    window.present();
    STATE.with(|s| *s.borrow_mut() = Some(Shown { agent: c.agent, window, body }));
}

fn close_if_current(w: &gtk::Window) {
    let current = STATE.with(|s| s.borrow().as_ref().is_some_and(|x| &x.window == w));
    if current {
        hide();
    } else {
        w.close();
    }
}

fn label(text: &str, class: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    l.style_context().add_class(class);
    l
}

fn rgb([r, g, b]: [u8; 3]) -> (f64, f64, f64) {
    (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0)
}

fn rgba([r, g, b, a]: [u8; 4]) -> (f64, f64, f64, f64) {
    (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0, a as f64 / 255.0)
}

/// Agent colour dot in the header.
fn dot(color: [u8; 3]) -> gtk::DrawingArea {
    let da = gtk::DrawingArea::new();
    da.set_size_request(14, 14);
    da.set_valign(gtk::Align::Center);
    let (r, g, b) = rgb(color);
    da.connect_draw(move |_, cr| {
        cr.set_source_rgb(r, g, b);
        cr.arc(7.0, 7.0, 6.0, 0.0, 2.0 * PI);
        let _ = cr.fill_preserve();
        // Outline so a light agent colour (Codex) stays visible on light themes.
        cr.set_source_rgba(0.5, 0.5, 0.5, 0.6);
        cr.set_line_width(1.0);
        let _ = cr.stroke();
        Propagation::Proceed
    });
    da
}

/// Ring gauge with the remaining % in the middle, filled clockwise from 12 o'clock.
fn gauge(remaining: f64, stale: bool, palette: Palette) -> gtk::DrawingArea {
    const SIZE: i32 = 48;
    let da = gtk::DrawingArea::new();
    da.set_size_request(SIZE, SIZE);
    da.set_valign(gtk::Align::Center);
    let (r, g, b, a) = rgba(palette.gauge(remaining, stale));
    let track = palette.track.map(rgba);
    let text = pct(remaining);
    da.connect_draw(move |w, cr| {
        let fg = w.style_context().color(gtk::StateFlags::NORMAL);
        let c = SIZE as f64 / 2.0;
        let radius = c - 4.0;
        cr.set_line_width(5.0);
        if let Some((tr, tg, tb, ta)) = track {
            cr.set_source_rgba(tr, tg, tb, ta);
        } else {
            cr.set_source_rgba(fg.red(), fg.green(), fg.blue(), 0.18);
        }
        cr.arc(c, c, radius, 0.0, 2.0 * PI);
        let _ = cr.stroke();
        let frac = (remaining / 100.0).clamp(0.0, 1.0);
        if frac > 0.0 {
            cr.set_source_rgba(r, g, b, a);
            cr.set_line_cap(gtk::cairo::LineCap::Round);
            cr.arc(c, c, radius, -PI / 2.0, -PI / 2.0 + 2.0 * PI * frac);
            let _ = cr.stroke();
        }
        // Digits only, so the toy text API needs no font fallback.
        cr.set_source_rgba(fg.red(), fg.green(), fg.blue(), fg.alpha());
        cr.select_font_face("Sans", gtk::cairo::FontSlant::Normal, gtk::cairo::FontWeight::Bold);
        cr.set_font_size(12.0);
        if let Ok(ext) = cr.text_extents(&text) {
            cr.move_to(c - ext.width() / 2.0 - ext.x_bearing(), c - ext.height() / 2.0 - ext.y_bearing());
            let _ = cr.show_text(&text);
        }
        Propagation::Proceed
    });
    da
}

fn fill(body: &gtk::Box, c: &Content) {
    for child in body.children() {
        body.remove(&child);
    }

    let header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    header.pack_start(&dot(c.palette.agent(c.agent)), false, false, 0);
    header.pack_start(&label(&c.title, "ai-title"), true, true, 0);
    let close = gtk::Button::with_label("×");
    close.set_relief(gtk::ReliefStyle::None);
    close.set_focus_on_click(false);
    close.style_context().add_class("ai-close");
    close.connect_clicked(|_| hide());
    header.pack_end(&close, false, false, 0);
    body.pack_start(&header, false, false, 0);

    for row in &c.rows {
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.pack_start(&gauge(row.remaining, c.stale, c.palette), false, false, 0);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_valign(gtk::Align::Center);
        text.pack_start(&label(&format!("{}  残り {}%", row.label, pct(row.remaining)), "ai-label"), false, false, 0);
        text.pack_start(&label(&row.detail, "ai-sub"), false, false, 0);
        line.pack_start(&text, true, true, 0);
        body.pack_start(&line, false, false, 0);
    }

    for credit in &c.credits {
        body.pack_start(&label(&format!("{}　{}", credit.label, credit.value), "ai-sub"), false, false, 0);
    }

    let footer = label(&c.footer, if c.warn { "ai-warn" } else { "ai-sub" });
    footer.set_line_wrap(true);
    footer.set_ellipsize(gtk::pango::EllipsizeMode::None);
    body.pack_start(&footer, false, false, 0);
    body.show_all();
}
