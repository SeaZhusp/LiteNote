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

#[derive(Clone, Copy, Default)]
struct Adjustment {
    delta: i32,
    line: Option<(i32, i32, i32)>,
    gaps: Option<Gaps>,
}

fn adjust(src: [Span; 2], peers: &[[Span; 2]], k: usize, work: Span, limit: i32) -> Adjustment {
    let s = src[k];
    let cross = src[1 - k];
    let mut before = Vec::new();
    let mut after = Vec::new();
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
        if overlap > 0 {
            if t.1 <= s.0 {
                before.push((t, other));
            }
            if t.0 >= s.1 {
                after.push((t, other));
            }
        }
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
                    gaps: None,
                },
                priority,
                (-overlap).max(0),
            );
        }
    }
    // Only compare consecutive neighbours in the same row/column. The moving
    // list may sit between two lists, or extend an existing pair on either end.
    before.sort_by_key(|(t, _)| std::cmp::Reverse(t.1));
    after.sort_by_key(|(t, _)| t.0);
    let mut equal = |a: Span, b: Span, delta: i32, spans: [(i32, i32); 2]| {
        let shared = Span(a.0.max(b.0).max(cross.0), a.1.min(b.1).min(cross.1));
        let gap = spans[0].1 - spans[0].0;
        if shared.1 > shared.0 && gap > 0 && spans[1].1 > spans[1].0 {
            consider(
                Adjustment {
                    delta,
                    line: None,
                    gaps: Some(Gaps {
                        spans,
                        cross: shared.center(),
                    }),
                },
                0,
                gap,
            );
        }
    };
    if let (Some(&(l, a)), Some(&(r, b))) = (before.first(), after.first()) {
        let delta = ((r.0 - s.1) - (s.0 - l.1)) / 2;
        equal(a, b, delta, [(l.1, s.0 + delta), (s.1 + delta, r.0)]);
    }
    if let [(r, b), (l, a), ..] = before.as_slice() {
        let target = r.1 + (r.0 - l.1);
        equal(*a, *b, target - s.0, [(l.1, r.0), (r.1, target)]);
    }
    if let [(l, a), (r, b), ..] = after.as_slice() {
        let target = l.0 - (r.0 - l.1);
        equal(*a, *b, target - s.1, [(target, l.0), (l.1, r.0)]);
    }
    result
}

pub(super) fn arrange(src: RECT, others: &[(RECT, bool)], area: RECT, dpi: i32) -> Option<Match> {
    let s = axes(src);
    let peers = others.iter().map(|(r, _)| axes(*r)).collect::<Vec<_>>();
    let limit = (5 * dpi / 96).max(1);
    let work = axes(area);
    let mut x = adjust(s, &peers, 0, work[0], limit);
    let mut y = adjust(s, &peers, 1, work[1], limit);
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
    if x.line.is_none() && y.line.is_none() && x.gaps.is_none() && y.gaps.is_none() {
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
        gaps: [x.gaps, y.gaps],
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
            assert!(hit.gaps[0].is_none());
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
        assert!(drag(
            r(980, 117, 1558, 793),
            &[r(312, 111, 925, 785), r(1633, 124, 2378, 1508)]
        )
        .is_none());
        let a = r(10, 100, 300, 350);
        let b = r(10, 749, 300, 900);
        let hit = drag(r(10, 402, 300, 702), &[a, b]).unwrap();
        assert!(hit.gaps[1].is_some());
    }
}
