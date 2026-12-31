//! Magnetic guides: the pointer supplies the position. Only nearby alignments
//! may nudge it, independently on each axis. Never infer a global gutter.
use super::{Match, RECT};

#[derive(Clone, Copy)]
struct Span(i32, i32);
impl Span {
    fn center(self) -> i32 {
        self.0 + (self.1 - self.0) / 2
    }
    fn shift(self, d: i32) -> Self {
        Self(self.0 + d, self.1 + d)
    }
    fn overlap(self, b: Self) -> i32 {
        self.1.min(b.1) - self.0.max(b.0)
    }
}
fn axes(r: RECT) -> [Span; 2] {
    [Span(r.left, r.right), Span(r.top, r.bottom)]
}

#[derive(Clone, Copy)]
pub(super) struct Gaps {
    pub spans: [(i32, i32); 2],
    pub cross: i32,
}

#[derive(Clone, Copy)]
struct Measurement {
    gaps: Gaps,
    // Moving between two neighbours changes both gaps. At an end only
    // the gap beside the moving window changes.
    equal_delta: Option<i32>,
}

fn measure(src: [Span; 2], peers: &[[Span; 2]], k: usize, nearby: i32) -> Option<Measurement> {
    let s = src[k];
    let cross = src[1 - k];
    let mut neighbours = Vec::new();
    for p in peers {
        let t = p[k];
        let shared = Span(cross.0.max(p[1 - k].0), cross.1.min(p[1 - k].1));
        if shared.0 >= shared.1 {
            continue;
        }
        if t.1 <= s.0 || t.0 >= s.1 {
            neighbours.push((t, shared));
        }
    }
    // Prefer a row through the moving window with neighbours on both sides.
    // Stacked windows occupying the same column must not hide that row.
    let mut best = None;
    for &(a, sa) in &neighbours {
        for &(b, sb) in &neighbours {
            if a.1 >= b.0 {
                continue;
            }
            let shared = Span(sa.0.max(sb.0), sa.1.min(sb.1));
            if shared.0 >= shared.1 {
                continue;
            }
            let (spans, between) = if a.1 <= s.0 && b.0 >= s.1 {
                ([(a.1, s.0), (s.1, b.0)], true)
            } else if b.1 <= s.0 {
                ([(a.1, b.0), (b.1, s.0)], false)
            } else if a.0 >= s.1 {
                ([(s.1, a.0), (a.1, b.0)], false)
            } else {
                continue;
            };
            let first = spans[0].1 - spans[0].0;
            let second = spans[1].1 - spans[1].0;
            if first <= 0 || second <= 0 || first.max(second) > nearby {
                continue;
            }
            let score = (!between, first + second, shared.0 - shared.1);
            if best.as_ref().is_none_or(|(old, _)| score < *old) {
                best = Some((
                    score,
                    Measurement {
                        gaps: Gaps {
                            spans,
                            cross: shared.center(),
                        },
                        equal_delta: Some(if between {
                            (second - first) / 2
                        } else {
                            first - second
                        }),
                    },
                ));
            }
        }
    }
    if let Some((_, pair)) = best {
        return Some(pair);
    }
    // With just one neighbour, show its actual gap without snapping to a preset.
    neighbours
        .into_iter()
        .filter_map(|(t, shared)| {
            let span = if t.1 <= s.0 { (t.1, s.0) } else { (s.1, t.0) };
            let distance = span.1 - span.0;
            (distance > 0 && distance <= nearby).then_some((
                (distance, shared.0 - shared.1),
                Measurement {
                    gaps: Gaps {
                        spans: [span, (0, 0)],
                        cross: shared.center(),
                    },
                    equal_delta: None,
                },
            ))
        })
        .min_by_key(|(score, _)| *score)
        .map(|(_, m)| m)
}

#[derive(Clone, Copy, Default)]
struct Adjustment {
    delta: i32,
    line: Option<(i32, i32, i32)>,
}

fn adjust(
    src: [Span; 2],
    peers: &[[Span; 2]],
    k: usize,
    work: Span,
    limit: i32,
    nearby: i32,
) -> Adjustment {
    let s = src[k];
    let cross = src[1 - k];

    let mut best = None;
    let mut result = Adjustment::default();
    let mut consider = |a: Adjustment, priority: i32, distance: i32| {
        let score = (a.delta.abs(), priority, distance);
        if score.0 <= limit
            && s.0 + a.delta >= work.0
            && s.1 + a.delta <= work.1
            && best.is_none_or(|old| score < old)
        {
            best = Some(score);
            result = a;
        }
    };
    for peer in peers {
        let t = peer[k];
        let other = peer[1 - k];
        let overlap = cross.overlap(other);
        let start = other.0.min(cross.0);
        let end = other.1.max(cross.1);
        for (from, to, priority) in [
            (s.0, t.0, 1),
            (s.1, t.1, 1),
            (s.center(), t.center(), 2),
            (s.0, t.1, 3),
            (s.1, t.0, 3),
        ] {
            if priority == 3 && overlap <= 0 {
                continue;
            }
            consider(
                Adjustment {
                    delta: to - from,
                    line: Some((start, end, to)),
                },
                priority,
                (-overlap).max(0),
            );
        }
    }
    if let Some(delta) = measure(src, peers, k, nearby).and_then(|m| m.equal_delta) {
        consider(Adjustment { delta, line: None }, 0, 0);
    }
    result
}

pub(super) fn arrange(src: RECT, others: &[(RECT, bool)], area: RECT, dpi: i32) -> Option<Match> {
    let s = axes(src);
    let peers = others.iter().map(|(r, _)| axes(*r)).collect::<Vec<_>>();
    let limit = (5 * dpi / 96).max(1);
    let work = axes(area);
    let nearby = 128 * dpi / 96;
    let mut x = adjust(s, &peers, 0, work[0], limit, nearby);
    let mut y = adjust(s, &peers, 1, work[1], limit, nearby);
    // Never introduce overlap when nudging an otherwise clear window.
    for p in &peers {
        if s[0].overlap(p[0]) <= 0
            && s[0].shift(x.delta).overlap(p[0]) > 0
            && s[1].shift(y.delta).overlap(p[1]) > 0
        {
            x = Adjustment::default();
        }
        if s[1].overlap(p[1]) <= 0
            && s[1].shift(y.delta).overlap(p[1]) > 0
            && s[0].shift(x.delta).overlap(p[0]) > 0
        {
            y = Adjustment::default();
        }
    }
    let final_axes = [s[0].shift(x.delta), s[1].shift(y.delta)];
    let gaps = [0, 1].map(|axis| measure(final_axes, &peers, axis, nearby).map(|m| m.gaps));
    if x.line.is_none()
        && y.line.is_none()
        && gaps.iter().all(Option::is_none)
        && x.delta == 0
        && y.delta == 0
    {
        return None;
    }
    let bounds = RECT {
        left: src.left + x.delta,
        right: src.right + x.delta,
        top: src.top + y.delta,
        bottom: src.bottom + y.delta,
    };
    Some(Match {
        bounds,
        horizontal: y.line,
        vertical: x.line,
        gaps,
    })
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
    const WORK: RECT = r(-2600, 0, 2600, 1600);
    fn drag(b: RECT, refs: &[RECT]) -> Option<Match> {
        let hit = arrange(
            b,
            &refs.iter().map(|r| (*r, false)).collect::<Vec<_>>(),
            WORK,
            96,
        );
        if let Some(m) = hit {
            assert_eq!(m.bounds.right - m.bounds.left, b.right - b.left);
            assert_eq!(m.bounds.bottom - m.bounds.top, b.bottom - b.top);
        }
        hit
    }
    #[test]
    fn arbitrary_gaps_survive_alignment() {
        for gap in [9, 17, 39, 80, 215] {
            let a = r(0, 100, 300, 550);
            let b = r(300 + gap, 104, 600 + gap, 440);
            let hit = drag(b, &[a]).unwrap();
            assert_eq!(hit.bounds, r(300 + gap, 100, 600 + gap, 436));
            if gap <= 128 {
                assert_eq!(hit.gaps[0].unwrap().spans[0], (300, 300 + gap));
            } else {
                assert!(hit.gaps[0].is_none());
            }
        }
    }
    #[test]
    fn centers_and_independent_axes() {
        let a = r(-900, 100, -600, 500);
        let b = r(-505, 152, -105, 452);
        let c = r(-450, 800, -150, 1000);
        assert_eq!(drag(b, &[a, c]).unwrap().bounds, r(-500, 150, -100, 450));
    }
    #[test]
    fn equal_spacing_inside_and_outside() {
        let a = r(0, 100, 300, 500);
        let c = r(700, 100, 1000, 500);
        let hit = drag(r(355, 105, 655, 405), &[a, c]).unwrap();
        assert_eq!(hit.gaps[0].unwrap().spans, [(300, 350), (650, 700)]);
        assert_eq!(
            drag(r(1048, 100, 1310, 400), &[hit.bounds, c])
                .unwrap()
                .bounds
                .left,
            1050
        );
        assert_eq!(
            drag(r(-252, 100, -52, 400), &[a, hit.bounds])
                .unwrap()
                .bounds
                .right,
            -50
        );
        assert_eq!(
            drag(r(369, 100, 669, 400), &[a, c]).unwrap().bounds.left,
            369
        );
    }
    #[test]
    fn no_forced_layout_or_far_snap() {
        let b = r(980, 117, 1558, 793);
        let m = drag(b, &[r(312, 111, 925, 785), r(1633, 124, 2378, 1508)]).unwrap();
        assert_eq!(m.bounds, b);
        assert_eq!(m.gaps[0].unwrap().spans, [(925, 980), (1558, 1633)]);
        let a = r(10, 100, 300, 350);
        let b = r(10, 749, 300, 900);
        let hit = drag(r(10, 402, 300, 702), &[a, b]).unwrap();
        assert!(hit.gaps[1].is_some());
    }
    #[test]
    fn stacked_neighbours_show_both_real_gaps_before_and_after_snap() {
        let refs = [
            (r(480, 1125, 1330, 1965), false),
            (r(480, 220, 1330, 1060), false),
            (r(2310, 220, 3350, 2000), false),
        ];
        let a = |x| arrange(r(x, 220, x + 790, 2000), &refs, r(0, 120, 3840, 2160), 288).unwrap();
        assert_eq!(a(1409).gaps[0].unwrap().spans, [(1330, 1409), (2199, 2310)]);
        assert_eq!(a(1410).gaps[0].unwrap().spans, [(1330, 1425), (2215, 2310)]);
        let mut outside = refs;
        outside[2].0 = r(1410, 220, 2200, 2000);
        let m = arrange(
            r(2289, 220, 3329, 2000),
            &outside,
            r(0, 120, 3840, 2160),
            288,
        )
        .unwrap();
        assert_eq!(m.bounds.left, 2280);
    }
}
