//! Tray icon rendering: circular gauges around an agent-colored center dot.
//!
//! Two windows (5h + weekly): outer ring = 5h, inner ring = weekly.
//! One window kind only: a single thick ring. Arcs start at 12 o'clock and run clockwise,
//! their length proportional to the remaining %.

use std::f64::consts::TAU;

use crate::model::{Agent, Kind, Snapshot, clamp_pct};

pub const SIZE: u32 = 32;

const SS: usize = 4; // supersampling per axis for anti-aliasing
const CENTER: f64 = SIZE as f64 / 2.0;

const EDGE: [u8; 4] = [40, 40, 40, 220];
const TRACK: [u8; 4] = [128, 128, 128, 90];
const GREEN: [u8; 4] = [52, 199, 89, 255];
const YELLOW: [u8; 4] = [255, 204, 0, 255];
const RED: [u8; 4] = [255, 59, 48, 255];
const GRAY: [u8; 4] = [150, 150, 150, 255];

struct Ring {
    inner: f64,
    outer: f64,
    value: Option<f64>,
}

fn fill_color(pct: f64, gray: bool) -> [u8; 4] {
    if gray {
        GRAY
    } else if pct > 50.0 {
        GREEN
    } else if pct >= 20.0 {
        YELLOW
    } else {
        RED
    }
}

/// Color of a single sample point, or None for transparent.
fn sample(x: f64, y: f64, rings: &[Ring], dot_r: f64, dot: [u8; 4], gray: bool) -> Option<[u8; 4]> {
    let (dx, dy) = (x - CENTER, y - CENTER);
    let r = (dx * dx + dy * dy).sqrt();
    if r <= dot_r {
        return Some(dot);
    }
    if r <= dot_r + 1.0 {
        return Some(EDGE); // outline so a light dot stays visible on light taskbars
    }
    for ring in rings {
        if r >= ring.inner && r <= ring.outer {
            // Clockwise angle from 12 o'clock, as a fraction 0..1.
            let frac = (dx.atan2(-dy).rem_euclid(TAU)) / TAU;
            return Some(match ring.value {
                Some(v) if frac < clamp_pct(v) / 100.0 => fill_color(clamp_pct(v), gray),
                _ => TRACK,
            });
        }
    }
    None
}

/// Render a SIZE x SIZE RGBA icon.
pub fn render(agent: Agent, snap: Option<&Snapshot>, stale: bool) -> Vec<u8> {
    render_at(agent, snap, stale, SIZE)
}

/// Same drawing at `size` x `size` pixels (geometry is defined on the 32px grid and scaled).
pub fn render_at(agent: Agent, snap: Option<&Snapshot>, stale: bool, size: u32) -> Vec<u8> {
    let gray = stale || snap.is_none();
    let five = snap.and_then(|s| s.min_of(Kind::FiveHour));
    let week = snap.and_then(|s| s.min_of(Kind::Weekly));
    let other = snap.and_then(|s| s.min_of(Kind::Other));

    let (rings, dot_r) = match (five, week) {
        (Some(_), Some(_)) => (
            vec![
                Ring { inner: 12.0, outer: 15.8, value: five },
                Ring { inner: 7.4, outer: 11.0, value: week },
            ],
            5.2,
        ),
        (single @ Some(_), None) | (None, single @ Some(_)) => {
            (vec![Ring { inner: 10.0, outer: 15.8, value: single }], 6.5)
        }
        // Only the fallback icon has no used window: draw it full, not like 0%.
        (None, None) => {
            let unused = snap.is_some_and(|s| s.windows.is_empty());
            (vec![Ring { inner: 10.0, outer: 15.8, value: if unused { Some(100.0) } else { other } }], 6.5)
        }
    };

    let [r, g, b] = agent.color();
    let dot = [r, g, b, 255];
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
                    if let Some(c) = sample(x, y, &rings, dot_r, dot, gray) {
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

    fn count(buf: &[u8], c: [u8; 4]) -> usize {
        buf.as_chunks::<4>().0.iter().filter(|p| **p == c).count()
    }

    #[test]
    fn buffer_length() {
        let expected = (SIZE * SIZE * 4) as usize;
        let s = snap(Kind::FiveHour, 42.0);
        for agent in Agent::ALL {
            assert_eq!(render(agent, None, false).len(), expected);
            assert_eq!(render(agent, Some(&s), false).len(), expected);
            assert_eq!(render(agent, Some(&s), true).len(), expected);
        }
    }

    /// `cargo test docs_icons -- --ignored` writes raw 128px RGBA renders to target/docs-icons
    /// (composed into docs/tray-icons.png by a script).
    #[test]
    #[ignore]
    fn docs_icons() {
        let two = |five: f64, week: f64| {
            Snapshot::new(
                None,
                vec![
                    Window { label: "5h".into(), kind: Kind::FiveHour, remaining: five, resets_at: None },
                    Window { label: "週".into(), kind: Kind::Weekly, remaining: week, resets_at: None },
                ],
            )
        };
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/docs-icons");
        std::fs::create_dir_all(&dir).unwrap();
        let cases = [
            ("claude", Agent::Claude, Some(two(72.0, 45.0)), false),
            ("codex", Agent::Codex, Some(two(88.0, 12.0)), false),
            ("antigravity", Agent::Antigravity, Some(snap(Kind::Weekly, 64.0)), false),
            ("error", Agent::Claude, Some(two(60.0, 80.0)), true),
        ];
        for (name, agent, s, stale) in cases {
            std::fs::write(dir.join(format!("{name}.rgba")), render_at(agent, s.as_ref(), stale, 128)).unwrap();
        }
    }

    #[test]
    fn arc_length_follows_remaining() {
        let full = count(&render(Agent::Claude, Some(&snap(Kind::FiveHour, 100.0)), false), GREEN);
        let most = count(&render(Agent::Claude, Some(&snap(Kind::FiveHour, 75.0)), false), GREEN);
        let empty = count(&render(Agent::Claude, Some(&snap(Kind::FiveHour, 0.0)), false), GREEN);
        assert!(full > most && most > 0);
        assert_eq!(empty, 0);
    }
}
