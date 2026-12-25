//! Transfer rates, derived from two readings of the kernel's counters, and the chart of the last minute.

use gpui_kit::{
    App, Bounds, Hsla, IntoElement, PathBuilder, Pixels, Point, Styled as _, Window, canvas,
    component::ActiveTheme as _, fill, point, px, size,
};
use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};
use wgrs_common::dbus::{PeerStats, TunnelStats};

use crate::theme::live;

/// Readings further apart than this (the window was hidden in between) say nothing about now.
const MAX_GAP: Duration = Duration::from_secs(4);
/// Between readings that are closer together (somebody chose another tunnel), the rate would be mostly chance.
const MIN_GAP: Duration = Duration::from_millis(500);
/// What the chart shows.
const PAST: Duration = Duration::from_secs(60);
/// The least that fills the chart, in bytes per second. An idle tunnel is a calm line.
const CALM: f64 = 2048.;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Transfer<T> {
    pub received: T,
    pub sent: T,
}

/// One reading of a tunnel's counters.
pub struct Traffic {
    pub last_handshake: u64,
    pub total: Transfer<u64>,
    /// Bytes per second. Unknown after a single reading.
    pub rate: Option<Transfer<f64>>,
    /// The rates of the last minute, the newest one at the end. `None` separates what does not belong together.
    past: VecDeque<(Instant, Option<Transfer<f64>>)>,
    /// The rate at the top of the chart.
    top: f64,
    peers: HashMap<String, PeerStats>,
    at: Instant,
}

impl Traffic {
    /// `is_new` means that it just connected, so that everything starts at zero.
    pub fn new(stats: TunnelStats, at: Instant, previous: Option<Self>, is_new: bool) -> Self {
        let previous = match previous {
            Some(previous) if at.duration_since(previous.at) < MIN_GAP => return previous,
            previous => previous,
        };
        let last_handshake = stats.peers.iter().map(|peer| peer.last_handshake).max().unwrap_or(0);
        let total = Transfer {
            received: stats.peers.iter().map(|peer| peer.received).sum(),
            sent: stats.peers.iter().map(|peer| peer.sent).sum(),
        };
        let rate = previous.as_ref().and_then(|previous| {
            let elapsed = at.duration_since(previous.at);
            if elapsed > MAX_GAP {
                return None;
            }
            let (mut received, mut sent) = (0, 0);
            for peer in &stats.peers {
                let before = previous.peer(&peer.public_key);
                received += since(before.map(|before| before.received), peer.received);
                sent += since(before.map(|before| before.sent), peer.sent);
            }
            let seconds = elapsed.as_secs_f64();
            Some(Transfer { received: received as f64 / seconds, sent: sent as f64 / seconds })
        });
        let rate = rate.or((is_new && previous.is_none()).then(Transfer::default));
        let (mut past, top) = previous.map(|previous| (previous.past, previous.top)).unwrap_or_default();
        // One more than what is visible, so that the line does not end before the edge.
        while past.get(1).is_some_and(|(then, _)| at.duration_since(*then) > PAST) {
            past.pop_front();
        }
        // The line begins at the edge, not where the first reading had nothing to compare with.
        if rate.is_some() || !past.is_empty() {
            past.push_back((at, rate));
        }
        let highest = past.iter().filter_map(|(_, rate)| *rate);
        let highest = highest.map(|rate| rate.received.max(rate.sent)).fold(CALM, f64::max);
        let peers = stats.peers.into_iter().map(|peer| (peer.public_key.clone(), peer)).collect();
        let top = follow(top, highest);
        Self { last_handshake, total, rate, past, top, peers, at }
    }

    /// What was received and what was sent, each in runs without a gap. They start at the left like something that
    /// is being recorded, and move on when the minute is full.
    fn lines(&self) -> (Vec<Line>, Vec<Line>) {
        let start = self.past.front().map_or(self.at, |(first, _)| *first);
        let end = self.at.max(start + PAST);
        let line = |of: fn(Transfer<f64>) -> f64| {
            let place = |(at, rate): &(Instant, Option<Transfer<f64>>)| {
                let x = 1. - end.duration_since(*at).as_secs_f32() / PAST.as_secs_f32();
                // The root, so that little traffic is still visible next to much.
                rate.map(|rate| (x, (of(rate) / self.top).min(1.).sqrt() as f32))
            };
            let points: Vec<_> = self.past.iter().map(place).collect();
            points
                .split(Option::is_none)
                .map(|run| from_the_edge(run.iter().flatten().copied().collect()))
                .collect()
        };
        (line(|rate| rate.received), line(|rate| rate.sent))
    }

    pub fn peer(&self, public_key: &str) -> Option<&PeerStats> {
        self.peers.get(public_key)
    }
}

/// The oldest point is from before the minute. The line begins where it crosses the edge instead.
fn from_the_edge(mut line: Line) -> Line {
    if let [first, second, ..] = &mut line[..]
        && first.0 < 0.
    {
        *first = (0., first.1 + (second.1 - first.1) * first.0 / (first.0 - second.0));
    }
    line
}

/// Moves the top of the chart to where it should be in several steps, so that one burst does not make everything
/// before it jump: quickly up, because it does not fit, and slowly down.
fn follow(top: f64, highest: f64) -> f64 {
    if top == 0. {
        return highest;
    }
    top * (highest / top).powf(if highest > top { 0.6 } else { 0.12 })
}

/// The last minute, up to the edges of the panel that it is at the bottom of. It changes with every reading and not
/// in between.
pub fn chart(traffic: Option<&Traffic>, is_connected: bool, cx: &App) -> impl IntoElement + use<> {
    let (received, sent) = traffic.map(Traffic::lines).unwrap_or_default();
    let (green, line) = (live(cx), cx.theme().chart_2);
    let base = if is_connected { green.opacity(0.4) } else { cx.theme().border };
    let corner = cx.theme().radius_lg;
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            // Above the round corners, which nothing clips.
            let floor = Bounds::new(
                bounds.origin + point(px(0.), bounds.size.height - corner),
                size(bounds.size.width, px(1.)),
            );
            window.paint_quad(fill(floor, base));
            for run in &received {
                draw(run, Some(green.opacity(0.16)), green, bounds, corner, window);
            }
            for run in &sent {
                draw(run, None, line, bounds, corner, window);
            }
        },
    )
    .size_full()
}

/// `x` from 0, a minute ago, to 1, now, and `y` from 0 to 1 at the top.
type Line = Vec<(f32, f32)>;

fn draw(
    run: &Line,
    area: Option<Hsla>,
    color: Hsla,
    bounds: Bounds<Pixels>,
    corner: Pixels,
    window: &mut Window,
) {
    const STROKE: Pixels = px(1.5);
    let floor = bounds.bottom() - corner;
    let height = floor - bounds.top() - STROKE;
    let place = |(x, y): (f32, f32)| point(bounds.left() + bounds.size.width * x, floor - height * y);
    let points: Vec<_> = run.iter().copied().map(place).collect();
    let [first, .., last] = &points[..] else { return };

    let trace = |path: &mut PathBuilder| {
        let slopes = slopes(&points);
        for (pair, slope) in points.windows(2).zip(slopes.windows(2)) {
            let third = (pair[1].x - pair[0].x) / 3.;
            let leaving = point(pair[0].x + third, pair[0].y + third * slope[0]);
            let arriving = point(pair[1].x - third, pair[1].y - third * slope[1]);
            path.cubic_bezier_to(pair[1], leaving, arriving);
        }
    };
    if let Some(area) = area {
        // Follows the corners of the panel.
        let bottom = bounds.bottom();
        let (left, right) = (first.x.max(bounds.left() + corner), last.x.min(bounds.right() - corner));
        let mut path = PathBuilder::fill();
        path.move_to(point(left, bottom));
        path.curve_to(point(first.x, floor), point(first.x, bottom));
        path.line_to(*first);
        trace(&mut path);
        path.line_to(point(last.x, floor));
        path.curve_to(point(right, bottom), point(last.x, bottom));
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, area);
        }
    }
    let mut path = PathBuilder::stroke(STROKE);
    path.move_to(*first);
    trace(&mut path);
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// For a smooth line that never goes beyond its points (Fritsch and Carlson): it must not show traffic that never
/// was, or less than none.
fn slopes(points: &[Point<Pixels>]) -> Vec<f32> {
    let steps: Vec<f32> = points
        .windows(2)
        .map(|pair| (pair[1].y - pair[0].y) / (pair[1].x - pair[0].x).max(px(0.01)))
        .collect();
    let mut slopes = vec![0.; points.len()];
    for (index, pair) in steps.windows(2).enumerate() {
        if pair[0] * pair[1] > 0. {
            slopes[index + 1] = 2. * pair[0] * pair[1] / (pair[0] + pair[1]);
        }
    }
    slopes
}

/// Counters start again at zero when a peer is removed and added, or the tunnel is restarted.
fn since(before: Option<u64>, now: u64) -> u64 {
    before.and_then(|before| now.checked_sub(before)).unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(peers: &[(&str, u64, u64)]) -> TunnelStats {
        let peers = peers.iter().map(|&(key, received, sent)| PeerStats {
            public_key: key.into(),
            received,
            sent,
            ..Default::default()
        });
        TunnelStats { peers: peers.collect(), ..Default::default() }
    }

    #[test]
    fn rates() {
        let start = Instant::now();
        let first = Traffic::new(stats(&[("a", 1000, 50), ("b", 10, 10)]), start, None, false);
        assert_eq!(first.rate, None);

        let later = start + Duration::from_secs(2);
        // The counters of `b` restarted.
        let second = Traffic::new(stats(&[("b", 4, 0), ("a", 3000, 50)]), later, Some(first), false);
        assert_eq!(second.rate, Some(Transfer { received: 1002., sent: 0. }));

        let much_later = later + Duration::from_secs(60);
        assert_eq!(Traffic::new(stats(&[("a", 9000, 50)]), much_later, Some(second), false).rate, None);
    }

    /// Nothing clips the chart, so whatever is before its minute would be next to the panel.
    #[test]
    fn chart_stays_in_its_minute() {
        let start = Instant::now();
        let mut traffic = None;
        for second in 0..=70 {
            // Not on the second, as in life.
            let at = start + Duration::from_millis(second * 1007);
            let counters = stats(&[("a", 1000 * second * second, 50 * second)]);
            traffic = Some(Traffic::new(counters, at, traffic, true));
        }
        let (received, sent) = traffic.unwrap().lines();
        for line in [&received[..], &sent[..]].concat() {
            assert_eq!((line[0].0, line.last().unwrap().0), (0., 1.));
            assert!(line.is_sorted_by(|a, b| a.0 < b.0));
        }
    }
}
