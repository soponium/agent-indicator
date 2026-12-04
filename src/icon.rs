//! Tray icon rendering: circular gauges around an agent-colored center dot.
//!
//! `Style::Rings`: outer ring = 5h, inner ring = weekly (or a single thick ring for one kind).
//! Arcs start at 12 o'clock and run clockwise.
//! `Style::Split`: a single ring split horizontally into an upper semicircle (5h) and lower
//! semicircle (weekly), each growing left-to-right from 9 o'clock to 3 o'clock.

use std::f64::consts::{PI, TAU};

use crate::config::{Palette, Style};
use crate::model::{Agent, Kind, Snapshot, clamp_pct};

pub const SIZE: u32 = 32;

const SS: usize = 4; // supersampling per axis for anti-aliasing
const CENTER: f64 = SIZE as f64 / 2.0;

const EDGE: [u8; 4] = [40, 40, 40, 220];
const TRACK: [u8; 4] = [128, 128, 128, 90];

const SPLIT_INNER: f64 = 10.0;
const SPLIT_OUTER: f64 = 15.8;
const SPLIT_GAP: f64 = 1.2;

struct Ring {
    inner: f64,
    outer: f64,
    value: Option<f64>,
}

enum Gauge {
    Rings(Vec<Ring>),
    Split { top: Option<f64>, bottom: Option<f64> },
}

struct Draw<'a> {
    gauge: Gauge,
    dot_r: f64,
    dot: [u8; 4],
    track: [u8; 4],
    gray: bool,
    palette: &'a Palette,
}

/// Color of a single sample point, or None for transparent.
fn sample(x: f64, y: f64, d: &Draw<'_>) -> Option<[u8; 4]> {
    let (dx, dy) = (x - CENTER, y - CENTER);
    let r = (dx * dx + dy * dy).sqrt();
    if r <= d.dot_r {
        return Some(d.dot);
    }
    if r <= d.dot_r + 1.0 {
        return Some(EDGE); // outline so a light dot stays visible on light taskbars
    }
    match &d.gauge {
        Gauge::Rings(rings) => {
            for ring in rings {
                if r >= ring.inner && r <= ring.outer {
                    // Clockwise angle from 12 o'clock, as a fraction 0..1.
                    let frac = (dx.atan2(-dy).rem_euclid(TAU)) / TAU;
                    return Some(match ring.value {
                        Some(v) if frac < clamp_pct(v) / 100.0 => d.palette.gauge(clamp_pct(v), d.gray),
                        _ => d.track,
                    });
                }
            }
            None
        }
        Gauge::Split { top, bottom } => {
            if (SPLIT_INNER..=SPLIT_OUTER).contains(&r) && dy.abs() >= SPLIT_GAP {
                // Left (9 o'clock) to right (3 o'clock), as a fraction 0..1.
                let frac = (PI - dy.abs().atan2(dx)) / PI;
                let value = if dy < 0.0 { *top } else { *bottom };
                return Some(match value {
                    Some(v) if frac < clamp_pct(v) / 100.0 => d.palette.gauge(clamp_pct(v), d.gray),
                    _ => d.track,
                });
            }
            None
        }
    }
}

/// Render a SIZE x SIZE RGBA icon.
pub fn render(agent: Agent, snap: Option<&Snapshot>, stale: bool, palette: &Palette, style: Style) -> Vec<u8> {
    render_at(agent, snap, stale, palette, style, SIZE)
}

/// Same drawing at `size` x `size` pixels (geometry is defined on the 32px grid and scaled).
pub fn render_at(
    agent: Agent,
    snap: Option<&Snapshot>,
    stale: bool,
    palette: &Palette,
    style: Style,
    size: u32,
) -> Vec<u8> {
    let gray = stale || snap.is_none();
    let five = snap.and_then(|s| s.min_of(Kind::FiveHour));
    let week = snap.and_then(|s| s.min_of(Kind::Weekly));
    let other = snap.and_then(|s| s.min_of(Kind::Other));

    let (gauge, dot_r) = match style {
        Style::Rings => match (five, week) {
            (Some(_), Some(_)) => (
                Gauge::Rings(vec![
                    Ring { inner: 12.0, outer: 15.8, value: five },
                    Ring { inner: 7.4, outer: 11.0, value: week },
                ]),
                5.2,
            ),
            (single @ Some(_), None) | (None, single @ Some(_)) => {
                (Gauge::Rings(vec![Ring { inner: 10.0, outer: 15.8, value: single }]), 6.5)
            }
            // Only the fallback icon has no used window: draw it full, not like 0%.
            (None, None) => {
                let unused = snap.is_some_and(|s| s.windows.is_empty());
                (
                    Gauge::Rings(vec![Ring {
                        inner: 10.0,
                        outer: 15.8,
                        value: if unused { Some(100.0) } else { other },
                    }]),
                    6.5,
                )
            }
        },
        Style::Split => {
            if five.is_none() && week.is_none() && other.is_some() {
                // Only Kind::Other (e.g. Codex free 30d): fall back to a full single ring.
                (Gauge::Rings(vec![Ring { inner: 10.0, outer: 15.8, value: other }]), 6.5)
            } else if snap.is_some_and(|s| s.windows.is_empty()) {
                // Fallback icon with no used windows: draw both halves full.
                (Gauge::Split { top: Some(100.0), bottom: Some(100.0) }, 6.5)
            } else {
                (Gauge::Split { top: five, bottom: week }, 6.5)
            }
        }
    };

    let [r, g, b] = palette.agent(agent);
    let draw = Draw {
        gauge,
        dot_r,
        dot: [r, g, b, 255],
        track: palette.track.unwrap_or(TRACK),
        gray,
        palette,
    };
    let mut buf = vec![0u8; (size * size * 4) as usize];
    let n = (SS * SS) as f64;
    let scale = SIZE as f64 / size as f64;

    for py in 0..size as usize {
        for px in 0..size as usize {
            // Accumulate premultiplied color over sub-samples.
            let mut acc = [0f64; 4];
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = (px as f64 + (sx as f64 + 0.5) / SS as f64) * scale;
                    let y = (py as f64 + (sy as f64 + 0.5) / SS as f64) * scale;
                    if let Some(c) = sample(x, y, &draw) {
                        let a = c[3] as f64 / 255.0;
                        acc[0] += c[0] as f64 * a;
                        acc[1] += c[1] as f64 * a;
                        acc[2] += c[2] as f64 * a;
                        acc[3] += a;
                    }
                }
            }
            let i = (py * size as usize + px) * 4;
            if acc[3] > 0.0 {
                for k in 0..3 {
                    buf[i + k] = (acc[k] / acc[3]).round() as u8;
                }
                buf[i + 3] = (acc[3] / n * 255.0).round() as u8;
            }
        }
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Window;

    fn snap(kind: Kind, remaining: f64) -> Snapshot {
        Snapshot::new(None, vec![Window { label: "test".into(), kind, remaining, resets_at: None }])
    }

    fn two(five: f64, week: f64) -> Snapshot {
        Snapshot::new(
            None,
            vec![
                Window { label: "5h".into(), kind: Kind::FiveHour, remaining: five, resets_at: None },
                Window { label: "週".into(), kind: Kind::Weekly, remaining: week, resets_at: None },
            ],
        )
    }

    fn count(buf: &[u8], c: [u8; 4]) -> usize {
        buf.as_chunks::<4>().0.iter().filter(|p| **p == c).count()
    }

    fn pixel(buf: &[u8], x: usize, y: usize) -> [u8; 4] {
        let i = (y * SIZE as usize + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    fn count_in(buf: &[u8], xs: std::ops::Range<usize>, ys: std::ops::Range<usize>, c: [u8; 4]) -> usize {
        let mut n = 0;
        for y in ys {
            for x in xs.clone() {
                if pixel(buf, x, y) == c {
                    n += 1;
                }
            }
        }
        n
    }

    #[test]
    fn buffer_length() {
        let expected = (SIZE * SIZE * 4) as usize;
        let s = snap(Kind::FiveHour, 42.0);
        let p = Palette::default();
        for style in [Style::Rings, Style::Split] {
            for agent in Agent::ALL {
                assert_eq!(render(agent, None, false, &p, style).len(), expected);
                assert_eq!(render(agent, Some(&s), false, &p, style).len(), expected);
                assert_eq!(render(agent, Some(&s), true, &p, style).len(), expected);
            }
        }
    }

    /// `cargo test docs_icons -- --ignored` writes raw 128px RGBA renders to target/docs-icons
    /// (composed into docs/tray-icons.png by a script).
    #[test]
    #[ignore]
    fn docs_icons() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/docs-icons");
        std::fs::create_dir_all(&dir).unwrap();
        let p = Palette::default();
        let cases = [
            ("claude", Agent::Claude, Some(two(72.0, 45.0)), false, Style::Rings),
            ("codex", Agent::Codex, Some(two(88.0, 12.0)), false, Style::Rings),
            ("antigravity", Agent::Antigravity, Some(snap(Kind::Weekly, 64.0)), false, Style::Rings),
            ("error", Agent::Claude, Some(two(60.0, 80.0)), true, Style::Rings),
            ("split_claude", Agent::Claude, Some(two(72.0, 45.0)), false, Style::Split),
            ("split_codex", Agent::Codex, Some(two(88.0, 12.0)), false, Style::Split),
            ("split_antigravity", Agent::Antigravity, Some(snap(Kind::Weekly, 64.0)), false, Style::Split),
            ("split_error", Agent::Claude, Some(two(60.0, 80.0)), true, Style::Split),
        ];
        for (name, agent, s, stale, style) in cases {
            std::fs::write(
                dir.join(format!("{name}.rgba")),
                render_at(agent, s.as_ref(), stale, &p, style, 128),
            )
            .unwrap();
        }
    }

    #[test]
    fn arc_length_follows_remaining() {
        let p = Palette::default();
        let full = count(&render(Agent::Claude, Some(&snap(Kind::FiveHour, 100.0)), false, &p, Style::Rings), p.high);
        let most = count(&render(Agent::Claude, Some(&snap(Kind::FiveHour, 75.0)), false, &p, Style::Rings), p.high);
        let empty = count(&render(Agent::Claude, Some(&snap(Kind::FiveHour, 0.0)), false, &p, Style::Rings), p.high);
        assert!(full > most && most > 0);
        assert_eq!(empty, 0);
    }

    #[test]
    fn split_top_and_bottom_halves() {
        let p = Palette::default();

        let top_only = render(Agent::Claude, Some(&two(100.0, 0.0)), false, &p, Style::Split);
        assert!(count_in(&top_only, 0..32, 0..15, p.high) > 0);
        for c in [p.high, p.mid, p.low] {
            assert_eq!(count_in(&top_only, 0..32, 18..32, c), 0);
        }

        let bottom_only = render(Agent::Claude, Some(&two(0.0, 100.0)), false, &p, Style::Split);
        assert!(count_in(&bottom_only, 0..32, 18..32, p.high) > 0);
        for c in [p.high, p.mid, p.low] {
            assert_eq!(count_in(&bottom_only, 0..32, 0..15, c), 0);
        }
    }

    #[test]
    fn split_grows_left_to_right() {
        let p = Palette::default();
        let buf = render(Agent::Claude, Some(&snap(Kind::FiveHour, 50.0)), false, &p, Style::Split);
        // 50% uses p.mid (remaining <= mid_at).
        assert!(count_in(&buf, 0..16, 0..14, p.mid) > 0);
        for c in [p.high, p.mid, p.low] {
            assert_eq!(count_in(&buf, 18..32, 0..14, c), 0);
        }
    }

    #[test]
    fn split_has_horizontal_slit() {
        let p = Palette::default();
        let buf = render(Agent::Claude, Some(&two(100.0, 100.0)), false, &p, Style::Split);
        for y in 15..=16 {
            for x in (0..6).chain(26..32) {
                assert_eq!(pixel(&buf, x, y)[3], 0, "expected slit at ({x}, {y})");
            }
        }
    }

    #[test]
    fn split_other_only_falls_back_to_rings() {
        let p = Palette::default();
        let s = snap(Kind::Other, 65.0);
        assert_eq!(
            render(Agent::Codex, Some(&s), false, &p, Style::Split),
            render(Agent::Codex, Some(&s), false, &p, Style::Rings),
        );
    }
}
