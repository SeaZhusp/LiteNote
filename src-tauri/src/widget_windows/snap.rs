//! Interactive moves align positions on release. During resize, adjust only the
//! dragged edges of Windows' proposed rectangle, never the reference window.
mod guides;
use std::{cell::RefCell, collections::BTreeMap};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST},
    UI::{
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_MENU},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

#[derive(Default)]
struct Widget {
    compact: bool,
    moved: bool,
}

// All widget HWNDs belong to Tauri's UI thread. Never call Tauri or access
// SQLite from the native move loop.
thread_local! {
    static WIDGETS: RefCell<BTreeMap<isize, Widget>> = RefCell::new(BTreeMap::new());
}

const ID: usize = 0x4c4e29;
pub(super) fn install(hwnd: HWND, compact: bool) {
    if unsafe { SetWindowSubclass(hwnd, Some(callback), ID, 0) }.as_bool() {
        WIDGETS.with_borrow_mut(|all| all.entry(hwnd.0 as isize).or_default().compact = compact);
    }
}

unsafe extern "system" fn callback(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    let key = hwnd.0 as isize;
    match msg {
        WM_MOVING | WM_SIZING => {
            let result = DefSubclassProc(hwnd, msg, w, l);
            let moving = msg == WM_MOVING;
            WIDGETS.with_borrow_mut(|all| {
                if let Some(item) = all.get_mut(&key) {
                    item.moved = moving;
                }
            });
            if l.0 != 0 && GetAsyncKeyState(VK_MENU.0 as i32) >= 0 {
                // Windows owns this RECT. Moves only preview the release position.
                let proposed = &mut *(l.0 as *mut RECT);
                let edge = (!moving).then_some(w.0 as u32);
                if let Some((hit, dpi)) = snap(hwnd, *proposed, edge) {
                    guides::show(hwnd, hit, dpi);
                    if !moving {
                        *proposed = hit.bounds;
                        return LRESULT(1);
                    }
                    return result;
                }
            }
            guides::clear();
            return result;
        }
        WM_ENTERSIZEMOVE | WM_CANCELMODE => {
            guides::clear();
            WIDGETS.with_borrow_mut(|all| {
                if let Some(item) = all.get_mut(&key) {
                    item.moved = false;
                }
            });
        }
        WM_NCDESTROY => {
            guides::clear();
            WIDGETS.with_borrow_mut(|all| all.remove(&key));
            let _ = RemoveWindowSubclass(hwnd, Some(callback), ID);
        }
        WM_EXITSIZEMOVE => {
            guides::clear();
            let moved = WIDGETS.with_borrow_mut(|all| {
                all.get_mut(&key)
                    .is_some_and(|item| std::mem::take(&mut item.moved))
            });
            if moved && GetAsyncKeyState(VK_MENU.0 as i32) >= 0 {
                let mut current = RECT::default();
                if GetWindowRect(hwnd, &mut current).is_ok() {
                    if let Some((hit, _)) = snap(hwnd, current, None) {
                        let r = hit.bounds;
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            r.left,
                            r.top,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                        );
                    }
                }
            }
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, w, l)
}

unsafe fn snap(hwnd: HWND, current: RECT, edge: Option<u32>) -> Option<(Match, i32)> {
    if IsZoomed(hwnd).as_bool() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !GetMonitorInfoW(
        MonitorFromRect(&current, MONITOR_DEFAULTTONEAREST),
        &mut info,
    )
    .as_bool()
    {
        return None;
    }
    let key = hwnd.0 as isize;
    let (compact, peers) = WIDGETS.with_borrow(|all| {
        (
            all.get(&key).is_some_and(|item| item.compact),
            all.iter()
                .filter(|(id, _)| **id != key)
                .map(|(&id, item)| (id, item.compact))
                .collect::<Vec<_>>(),
        )
    });
    let mut others = Vec::new();
    for (id, small) in peers {
        let peer = HWND(id as *mut _);
        let mut rect = RECT::default();
        if IsWindowVisible(peer).as_bool()
            && !IsIconic(peer).as_bool()
            && GetWindowRect(peer, &mut rect).is_ok()
        {
            others.push((rect, small));
        }
    }
    let dpi = GetDpiForWindow(hwnd).max(1) as i32;
    let hit = match edge {
        Some(_) if compact => None,
        Some(edge) => resized(current, edge, &others, info.rcWork, dpi),
        None => placement(current, &others, info.rcWork, 16 * dpi / 96),
    }?;
    Some((hit, dpi))
}

#[derive(Clone, Copy)]
struct Match {
    bounds: RECT,
    horizontal: Option<(i32, i32, i32)>, // x range and y
    vertical: Option<(i32, i32, i32)>,   // y range and x
}

fn resized(src: RECT, edge: u32, others: &[(RECT, bool)], area: RECT, dpi: i32) -> Option<Match> {
    let left = matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT);
    let top = matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT);
    let width = left || matches!(edge, WMSZ_RIGHT | WMSZ_TOPRIGHT | WMSZ_BOTTOMRIGHT);
    let height = top || matches!(edge, WMSZ_BOTTOM | WMSZ_BOTTOMLEFT | WMSZ_BOTTOMRIGHT);
    let tolerance = 16 * dpi / 96;
    let nearby = 128 * dpi / 96;
    let mut out = src;
    let mut x_ref = None;
    let mut y_ref = None;
    for &(a, compact) in others {
        if compact {
            continue;
        }
        let dx = (src.left - a.right).max(a.left - src.right).max(0);
        let dy = (src.top - a.bottom).max(a.top - src.bottom).max(0);
        let distance = dx.max(dy);
        if distance > nearby {
            continue;
        }
        // Compare corresponding desktop edges. The stationary edges may be offset.
        let (x, delta_x) = if left {
            (a.left, (a.left - src.left).abs())
        } else {
            (a.right, (a.right - src.right).abs())
        };
        let (y, delta_y) = if top {
            (a.top, (a.top - src.top).abs())
        } else {
            (a.bottom, (a.bottom - src.bottom).abs())
        };
        let score_x = (delta_x, distance);
        let score_y = (delta_y, distance);
        if width
            && (if left {
                x >= area.left && x < src.right
            } else {
                x <= area.right && x > src.left
            })
            && delta_x <= tolerance
            && x_ref.is_none_or(|(old, _)| score_x < old)
        {
            if left {
                out.left = x;
            } else {
                out.right = x;
            }
            x_ref = Some((score_x, a));
        }
        if height
            && (if top {
                y >= area.top && y < src.bottom
            } else {
                y <= area.bottom && y > src.top
            })
            && delta_y <= tolerance
            && y_ref.is_none_or(|(old, _)| score_y < old)
        {
            if top {
                out.top = y;
            } else {
                out.bottom = y;
            }
            y_ref = Some((score_y, a));
        }
    }
    let horizontal = y_ref.map(|(_, a)| {
        (
            out.left.min(a.left),
            out.right.max(a.right),
            if top { out.top } else { out.bottom },
        )
    });
    let vertical = x_ref.map(|(_, a)| {
        (
            out.top.min(a.top),
            out.bottom.max(a.bottom),
            if left { out.left } else { out.right },
        )
    });
    (horizontal.is_some() || vertical.is_some()).then_some(Match {
        bounds: out,
        horizontal,
        vertical,
    })
}

fn placement(src: RECT, others: &[(RECT, bool)], area: RECT, limit: i32) -> Option<Match> {
    let mut best = None;
    let (sw, sh) = (src.right - src.left, src.bottom - src.top);
    for &(dst, _) in others {
        let (dw, dh) = (dst.right - dst.left, dst.bottom - dst.top);
        let (w, h) = (sw, sh);
        let horizontal = src.right.min(dst.right) - src.left.max(dst.left);
        let vertical = src.bottom.min(dst.bottom) - src.top.max(dst.top);
        for (gap, offset, overlap, span, x, y) in [
            (
                src.left - dst.right,
                src.top - dst.top,
                vertical,
                sh.min(dh),
                dst.right,
                dst.top,
            ),
            (
                src.right - dst.left,
                src.top - dst.top,
                vertical,
                sh.min(dh),
                dst.left - w,
                dst.top,
            ),
            (
                src.top - dst.bottom,
                src.left - dst.left,
                horizontal,
                sw.min(dw),
                dst.left,
                dst.bottom,
            ),
            (
                src.bottom - dst.top,
                src.left - dst.left,
                horizontal,
                sw.min(dw),
                dst.left,
                dst.top - h,
            ),
        ] {
            if gap.abs() > limit || overlap * 2 < span || w <= 0 || h <= 0 {
                continue;
            }
            let r = RECT {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            if x < area.left
                || y < area.top
                || r.right > area.right
                || r.bottom > area.bottom
                || others.iter().any(|(o, _)| {
                    x < o.right && r.right > o.left && y < o.bottom && r.bottom > o.top
                })
            {
                continue;
            }
            let score = (gap.abs(), offset.abs());
            if best.as_ref().is_none_or(|(prev, _)| score < *prev) {
                best = Some((score, (r, dst)));
            }
        }
    }
    // The long guide joins the aligned edges, the short one marks the seam.
    best.map(|(_, (r, dst))| {
        let side_by_side = r.left == dst.right || r.right == dst.left;
        let (horizontal, vertical) = if side_by_side {
            (
                (r.left.min(dst.left), r.right.max(dst.right), r.top),
                (r.top, r.bottom.min(dst.bottom), r.left.max(dst.left)),
            )
        } else {
            (
                (r.left, r.right.min(dst.right), r.top.max(dst.top)),
                (r.top.min(dst.top), r.bottom.max(dst.bottom), r.left),
            )
        };
        Match {
            bounds: r,
            horizontal: Some(horizontal),
            vertical: Some(vertical),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn placement(src: RECT, others: &[(RECT, bool)], area: RECT, limit: i32) -> Option<RECT> {
        super::placement(src, others, area, limit).map(|hit| hit.bounds)
    }
    #[test]
    fn move_guides_preview_the_final_position_on_all_sides() {
        let peers = [(rect(-900, 400, 300, 350), false)];
        for (x, y, h, v) in [
            (-590, 420, (-900, -360, 400), (400, 680, -600)),
            (-1135, 420, (-1140, -600, 400), (400, 680, -900)),
            (-890, 742, (-900, -660, 750), (400, 1030, -900)),
            (-890, 112, (-900, -660, 400), (120, 750, -900)),
        ] {
            let hit = super::placement(rect(x, y, 240, 280), &peers, AREA, 16).unwrap();
            assert_eq!(hit.horizontal, Some(h));
            assert_eq!(hit.vertical, Some(v));
        }
    }
    fn resized(
        src: RECT,
        edge: u32,
        others: &[(RECT, bool)],
        area: RECT,
        dpi: i32,
    ) -> Option<RECT> {
        super::resized(src, edge, others, area, dpi).map(|hit| hit.bounds)
    }
    #[test]
    fn offset_tops_align_bottoms_and_ignore_equal_heights() {
        let a = [(rect(-900, 400, 300, 350), false)];
        let b = rect(-550, 440, 290, 320);
        let hit = super::resized(b, WMSZ_BOTTOM, &a, AREA, 96).unwrap();
        assert_eq!(hit.bounds, rect(-550, 440, 290, 310));
        assert_eq!(hit.horizontal, Some((-900, -260, 750)));
        assert_eq!(hit.vertical, None);
        assert_eq!(
            resized(rect(-550, 440, 290, 350), WMSZ_BOTTOM, &a, AREA, 96),
            None
        );
    }
    fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
        RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }
    const AREA: RECT = RECT {
        left: -1600,
        top: 0,
        right: 0,
        bottom: 1200,
    };
    #[test]
    fn matches_all_four_sides_on_negative_desktop() {
        let target = rect(-900, 400, 300, 350);
        for (x, y, a, b) in [
            (-590, 420, -600, 400),
            (-1135, 420, -1140, 400),
            (-890, 742, -900, 750),
            (-890, 112, -900, 120),
        ] {
            assert_eq!(
                placement(rect(x, y, 240, 280), &[(target, false)], AREA, 16),
                Some(rect(a, b, 240, 280))
            );
        }
    }
    #[test]
    fn ignores_distant_corners_obstacles_and_offscreen_results() {
        let target = rect(-900, 400, 300, 350);
        for src in [rect(-583, 420, 240, 280), rect(-595, 730, 240, 280)] {
            assert_eq!(placement(src, &[(target, false)], AREA, 16), None);
        }
        let src = rect(-595, 420, 240, 280);
        assert_eq!(
            placement(
                src,
                &[(target, false), (rect(-450, 500, 100, 100), false)],
                AREA,
                16
            ),
            None
        );
        assert_eq!(
            placement(src, &[(target, false)], rect(-1600, 0, 1230, 1200), 16),
            None
        );
    }
    #[test]
    fn corners_choose_independent_reference_windows() {
        let refs = [
            (rect(-900, 400, 300, 350), false),
            (rect(-560, 60, 300, 300), false),
        ];
        let b = rect(-550, 410, 280, 330);
        for (edge, expected) in [
            (WMSZ_LEFT, rect(-560, 410, 290, 330)),
            (WMSZ_RIGHT, rect(-550, 410, 290, 330)),
            (WMSZ_TOP, rect(-550, 400, 280, 340)),
            (WMSZ_BOTTOM, rect(-550, 410, 280, 340)),
            (WMSZ_TOPLEFT, rect(-560, 400, 290, 340)),
            (WMSZ_BOTTOMRIGHT, rect(-550, 410, 290, 340)),
        ] {
            assert_eq!(resized(b, edge, &refs, AREA, 96), Some(expected));
        }
    }
    #[test]
    fn resize_respects_distance_dpi_and_focus() {
        let a = rect(-900, 400, 300, 350);
        let b = rect(-550, 440, 280, 330);
        let check = |src, small, dpi| resized(src, WMSZ_BOTTOM, &[(a, small)], AREA, dpi);
        assert_eq!(check(b, false, 96), None);
        assert_eq!(check(b, true, 192), None);
        assert_eq!(check(b, false, 192), Some(rect(-550, 440, 280, 310)));
        assert_eq!(check(rect(-350, 440, 280, 310), false, 96), None);
    }
}
