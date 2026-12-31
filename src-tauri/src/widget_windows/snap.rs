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
        WM_SIZING => {
            let result = DefSubclassProc(hwnd, msg, w, l);
            if l.0 != 0 && GetAsyncKeyState(VK_MENU.0 as i32) >= 0 {
                // WM_SIZING supplies a writable screen-space RECT until we return.
                let proposed = &mut *(l.0 as *mut RECT);
                if let Some(r) = snap(hwnd, *proposed, Some(w.0 as u32)) {
                    *proposed = r;
                    return LRESULT(1);
                }
            }
            guides::clear();
            return result;
        }
        WM_ENTERSIZEMOVE | WM_MOVING => WIDGETS.with_borrow_mut(|all| {
            if let Some(item) = all.get_mut(&key) {
                item.moved = msg == WM_MOVING;
            }
        }),
        WM_CANCELMODE | WM_NCDESTROY => {
            guides::clear();
            if msg == WM_NCDESTROY {
                WIDGETS.with_borrow_mut(|all| all.remove(&key));
                let _ = RemoveWindowSubclass(hwnd, Some(callback), ID);
            }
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
                    if let Some(r) = snap(hwnd, current, None) {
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

unsafe fn snap(hwnd: HWND, current: RECT, edge: Option<u32>) -> Option<RECT> {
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
    match edge {
        Some(_) if compact => None,
        Some(edge) => {
            let hit = resized(current, edge, &others, info.rcWork, dpi)?;
            guides::show(hwnd, hit, dpi);
            Some(hit.bounds)
        }
        None => placement(current, &others, info.rcWork, 16 * dpi / 96),
    }
}

#[derive(Clone, Copy)]
struct Match {
    bounds: RECT,
    width_ref: Option<RECT>,
    height_ref: Option<RECT>,
}

fn resized(src: RECT, edge: u32, others: &[(RECT, bool)], area: RECT, dpi: i32) -> Option<Match> {
    let left = matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT);
    let top = matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT);
    let width = left || matches!(edge, WMSZ_RIGHT | WMSZ_TOPRIGHT | WMSZ_BOTTOMRIGHT);
    let height = top || matches!(edge, WMSZ_BOTTOM | WMSZ_BOTTOMLEFT | WMSZ_BOTTOMRIGHT);
    let tolerance = 12 * dpi / 96;
    let nearby = 128 * dpi / 96;
    let mut out = src;
    let mut width_ref = None;
    let mut height_ref = None;
    let mut best_w = None;
    let mut best_h = None;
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
        let dw = (a.right - a.left) - (src.right - src.left);
        let dh = (a.bottom - a.top) - (src.bottom - src.top);
        let score_w = (dw.abs(), distance);
        let score_h = (dh.abs(), distance);
        if width && dw.abs() <= tolerance && best_w.is_none_or(|old| score_w < old) {
            let (x, right) = if left {
                (src.left - dw, src.right)
            } else {
                (src.left, src.right + dw)
            };
            if x >= area.left && right <= area.right {
                out.left = x;
                out.right = right;
                best_w = Some(score_w);
                width_ref = Some(a);
            }
        }
        if height && dh.abs() <= tolerance && best_h.is_none_or(|old| score_h < old) {
            let (y, bottom) = if top {
                (src.top - dh, src.bottom)
            } else {
                (src.top, src.bottom + dh)
            };
            if y >= area.top && bottom <= area.bottom {
                out.top = y;
                out.bottom = bottom;
                best_h = Some(score_h);
                height_ref = Some(a);
            }
        }
    }
    (width_ref.is_some() || height_ref.is_some()).then_some(Match {
        bounds: out,
        width_ref,
        height_ref,
    })
}

fn placement(src: RECT, others: &[(RECT, bool)], area: RECT, limit: i32) -> Option<RECT> {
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
                best = Some((score, r));
            }
        }
    }
    best.map(|(_, r)| r)
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn exact_size_keeps_guide_on_dragged_axis_only() {
        let a = rect(-900, 400, 300, 350);
        let b = rect(-550, 400, 300, 350);
        let hit = super::resized(b, WMSZ_RIGHT, &[(a, false)], AREA, 96).unwrap();
        assert_eq!(hit.width_ref, Some(a));
        assert_eq!(hit.height_ref, None);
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
    fn snaps_only_dragged_dimensions() {
        let a = [(rect(-900, 400, 300, 350), false)];
        let b = rect(-550, 400, 290, 358);
        for (edge, expected) in [
            (WMSZ_LEFT, rect(-560, 400, 300, 358)),
            (WMSZ_RIGHT, rect(-550, 400, 300, 358)),
            (WMSZ_TOP, rect(-550, 408, 290, 350)),
            (WMSZ_BOTTOM, rect(-550, 400, 290, 350)),
            (WMSZ_TOPLEFT, rect(-560, 408, 300, 350)),
            (WMSZ_BOTTOMRIGHT, rect(-550, 400, 300, 350)),
        ] {
            assert_eq!(resized(b, edge, &a, AREA, 96), Some(expected));
        }
        assert_eq!(
            resized(rect(-550, 400, 310, 400), WMSZ_BOTTOMRIGHT, &a, AREA, 96),
            Some(rect(-550, 400, 300, 400))
        );
        assert_eq!(
            resized(rect(-550, 400, 360, 360), WMSZ_BOTTOMRIGHT, &a, AREA, 96),
            Some(rect(-550, 400, 360, 350))
        );
    }

    #[test]
    fn resize_respects_distance_dpi_and_focus() {
        let a = rect(-900, 400, 300, 350);
        let b = rect(-550, 400, 280, 350);
        let check = |src, small, dpi| resized(src, WMSZ_RIGHT, &[(a, small)], AREA, dpi);
        assert_eq!(check(b, false, 96), None);
        assert_eq!(check(b, true, 192), None);
        assert_eq!(check(b, false, 192), Some(rect(-550, 400, 300, 350)));
        assert_eq!(check(rect(-350, 400, 295, 350), false, 96), None);
    }
}
