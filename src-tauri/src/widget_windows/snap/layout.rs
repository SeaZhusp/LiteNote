//! Score one axis at a time, then reject pairs that would cover another list.
use super::{Match, RECT};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Span(i32, i32);
impl Span {
    fn len(self) -> i32 {
        self.1 - self.0
    }
    fn gap(self, b: Self) -> i32 {
        self.0.max(b.0) - self.1.min(b.1)
    }
    fn overlaps(self, b: Self) -> bool {
        -self.gap(b) * 2 >= self.len().min(b.len())
    }
}
fn axes(r: RECT) -> [Span; 2] {
    [Span(r.left, r.right), Span(r.top, r.bottom)]
}

// Infer spacing from the layout before the drag, so the cursor cannot change
// the detected gutter. A lone pair has no established spacing yet.
fn spacing(refs: &[[Span; 2]], origin: Option<RECT>, scale: i32) -> i32 {
    let mut gaps = Vec::new();
    for (i, a) in refs.iter().enumerate() {
        for b in refs[..i].iter().copied().chain(origin.map(axes)) {
            for k in 0..2 {
                let gap = a[k].gap(b[k]);
                if (0..=64 * scale / 96).contains(&gap) && a[1 - k].overlaps(b[1 - k]) {
                    gaps.push(gap);
                }
            }
        }
    }
    if gaps.len() < 2 {
        return 8 * scale / 96;
    }
    gaps.sort_unstable();
    gaps[(gaps.len() - 1) / 2]
}

#[derive(Clone, Copy)]
struct Choice {
    span: Span,
    score: i32,
    dock: bool,
    guide: Option<(i32, i32, i32)>,
}

fn choices(
    k: usize,
    src: [Span; 2],
    refs: &[[Span; 2]],
    radius: i32,
    gutter: i32,
    compact: bool,
    dpi: i32,
) -> Vec<Choice> {
    let s = src[k];
    let cross = src[1 - k];
    let mut options = vec![Choice {
        span: s,
        score: 0,
        dock: false,
        guide: None,
    }];
    let mut starts = Vec::new();
    let mut ends = Vec::new();
    for a in refs {
        let t = a[k];
        let other = a[1 - k];
        let gap = s.gap(t);
        if gap.abs() <= radius && cross.overlaps(other) {
            let after = s.0 > t.0;
            let edge = if after { t.1 + gutter } else { t.0 - gutter };
            let span = if after {
                Span(edge, edge + s.len())
            } else {
                Span(edge - s.len(), edge)
            };
            options.push(Choice {
                span,
                score: 35 + 20 * (radius - gap.abs()) / radius,
                dock: true,
                guide: Some((other.0, other.1, edge)),
            });
        }
        // Non-adjacent rows and columns can share a baseline. Only a nearby
        // perpendicular neighbour can actually activate the layout.
        if other.gap(cross) < -cross.len().min(other.len()) / 2 {
            continue;
        }
        if (s.0 - t.0).abs() <= radius {
            starts.push((t.0, other));
        }
        if (s.1 - t.1).abs() <= radius {
            ends.push((t.1, other));
        }
    }
    // Bound candidate pairs inside the native move loop even with many lists.
    for (lines, edge) in [(&mut starts, s.0), (&mut ends, s.1)] {
        lines.sort_by_key(|(pos, peer)| ((pos - edge).abs(), peer.gap(cross).abs()));
        lines.dedup_by_key(|(pos, _)| *pos);
        lines.truncate(8);
    }
    let mut add = |span: Span, edge: i32, peer: Span, count: i32| {
        let change = (span.len() - s.len()).abs();
        if span.len() <= 0 || change * 3 > s.len() || (compact && change != 0) {
            return;
        }
        let shift = (span.0 - s.0).abs().max((span.1 - s.1).abs());
        let shared = refs
            .iter()
            .filter(|a| {
                let t = a[k];
                (t.0 - span.0).abs() <= 8 * dpi / 96 || (t.1 - span.1).abs() <= 8 * dpi / 96
            })
            .count()
            .min(3) as i32;
        // Reward similar size, matching edges, proximity and repeated baselines.
        let score = 35 - 35 * change / s.len().max(1)
            + 15 * count
            + 20 * (radius - shift) / radius
            + 5 * shared;
        options.push(Choice {
            span,
            score,
            dock: false,
            guide: Some((peer.0.min(cross.0), peer.1.max(cross.1), edge)),
        });
    };
    for &(start, peer) in &starts {
        for &(end, other) in &ends {
            if peer == other {
                add(Span(start, end), start, peer, 2);
            }
        }
    }
    for &(start, peer) in &starts {
        add(Span(start, start + s.len()), start, peer, 1);
        for &(end, other) in &ends {
            if peer != other {
                add(Span(start, end), start, peer, 2);
            }
        }
    }
    for &(end, peer) in &ends {
        add(Span(end - s.len(), end), end, peer, 1);
    }
    // A perpendicular neighbour can supply the far edge of a docked list.
    if !compact {
        for i in 0..options.len() {
            let dock = options[i];
            if !dock.dock {
                continue;
            }
            let at_start = dock.guide.is_some_and(|(_, _, edge)| edge == dock.span.0);
            for &(edge, _) in if at_start { &ends } else { &starts } {
                let span = if at_start {
                    Span(dock.span.0, edge)
                } else {
                    Span(edge, dock.span.1)
                };
                let delta = (span.len() - s.len()).abs();
                if delta * 3 <= s.len() {
                    options.push(Choice {
                        span,
                        score: dock.score + 14 - 35 * delta / s.len(),
                        ..dock
                    });
                }
            }
        }
    }
    options
}

pub(super) fn arrange(
    src: RECT,
    others: &[(RECT, bool)],
    area: RECT,
    dpi: i32,
    compact: bool,
    origin: Option<RECT>,
    previous: Option<RECT>,
) -> Option<Match> {
    let src = axes(src);
    if src.iter().any(|s| s.len() <= 0) {
        return None;
    }
    let refs: Vec<_> = others
        .iter()
        .filter(|(_, small)| compact || !small)
        .map(|(r, _)| axes(*r))
        .collect();
    let gap = spacing(&refs, origin, dpi);
    let enter = dpi.max(1); // 96 logical pixels
    let radius = if previous.is_some() {
        128 * dpi / 96
    } else {
        enter
    };
    let xs = choices(0, src, &refs, radius, gap, compact, dpi);
    let ys = choices(1, src, &refs, radius, gap, compact, dpi);
    let two_axes = xs.iter().any(|c| c.dock) && ys.iter().any(|c| c.dock);
    let mut best = None;
    for x in xs {
        for y in &ys {
            if !x.dock && !y.dock && !(two_axes && x.guide.is_some() && y.guide.is_some()) {
                continue;
            }
            let r = RECT {
                left: x.span.0,
                right: x.span.1,
                top: y.span.0,
                bottom: y.span.1,
            };
            let retained = previous == Some(r);
            if !retained
                && ((x.span.0 - src[0].0).abs().max((x.span.1 - src[0].1).abs()) > enter
                    || (y.span.0 - src[1].0).abs().max((y.span.1 - src[1].1).abs()) > enter)
            {
                continue;
            }
            if r.left < area.left
                || r.top < area.top
                || r.right > area.right
                || r.bottom > area.bottom
                || others.iter().any(|(a, _)| {
                    r.left < a.right && r.right > a.left && r.top < a.bottom && r.bottom > a.top
                })
            {
                continue;
            }
            let score = x.score + y.score + if retained { 10 } else { 0 };
            if best.as_ref().is_none_or(|(old, _)| score > *old) {
                best = Some((
                    score,
                    Match {
                        bounds: r,
                        vertical: x
                            .guide
                            .map(|(start, end, edge)| (start.min(r.top), end.max(r.bottom), edge)),
                        horizontal: y
                            .guide
                            .map(|(start, end, edge)| (start.min(r.left), end.max(r.right), edge)),
                    },
                ));
            }
        }
    }
    best.map(|(_, hit)| hit)
}

#[cfg(test)]
mod tests {
    use super::*;
    const fn r(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }
    const WORK: RECT = r(0, 80, 2560, 1600);
    const FOUR: [RECT; 4] = [
        r(312, 111, 925, 785),
        r(312, 839, 925, 1500),
        r(985, 117, 1563, 793),
        r(1633, 123, 2378, 1508),
    ];
    fn layout(i: usize, src: RECT) -> RECT {
        let peers = FOUR
            .iter()
            .enumerate()
            .filter(|(n, _)| *n != i)
            .map(|(_, a)| (*a, false))
            .collect::<Vec<_>>();
        arrange(src, &peers, WORK, 192, false, Some(FOUR[i]), None)
            .unwrap()
            .bounds
    }
    #[test]
    fn short_list_stays_in_upper_row_near_tall_list() {
        for x in [985, 1010, 1040] {
            let b = layout(2, r(x, 117, x + 578, 793));
            assert_eq!((b.top, b.bottom), (111, 785));
            assert_eq!(b.right - b.left, 578);
        }
    }
    #[test]
    fn multiple_lists_supply_independent_edges() {
        let game = layout(0, FOUR[0]);
        assert_eq!(game, r(312, 117, 925, 793));
        let books = layout(1, FOUR[1]);
        assert_eq!((books.left, books.right, books.bottom), (312, 925, 1508));
        let dev = layout(3, FOUR[3]);
        assert_eq!(dev.bottom, 1500);
        assert!([111, 117].contains(&dev.top));
    }
    #[test]
    fn stable_spacing_and_release_radius() {
        let a = r(100, 100, 400, 500);
        let peer = [(a, false)];
        let at = |gap, last| {
            arrange(
                r(400 + gap, 130, 700 + gap, 490),
                &peer,
                WORK,
                96,
                false,
                None,
                last,
            )
            .map(|hit| hit.bounds)
        };
        let target = Some(r(408, 100, 708, 500));
        assert_eq!(at(80, None), target);
        assert_eq!(at(110, None), None);
        assert_eq!(at(110, target), target);
        assert_eq!(at(130, target), None);
        assert_eq!(spacing(&FOUR.map(axes), None, 192), 60);
    }
    #[test]
    fn focus_keeps_size_and_obstacles_block_docking() {
        let src = r(420, 140, 720, 480);
        let a = r(100, 100, 400, 500);
        let hit = arrange(src, &[(a, false)], WORK, 96, true, None, None).unwrap();
        assert_eq!(hit.bounds.bottom - hit.bounds.top, 340);
        assert!(arrange(
            src,
            &[(a, false), (r(500, 100, 600, 490), true)],
            WORK,
            96,
            false,
            None,
            None
        )
        .is_none());
        assert!(arrange(src, &[(a, false)], r(0, 0, 690, 600), 96, false, None, None).is_none());
    }
}
