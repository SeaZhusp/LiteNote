//! Snap only after an interactive move. Programmatic restores and manual resizing
//! must not move neighbouring windows or trigger another round of snapping.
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
        WM_ENTERSIZEMOVE | WM_MOVING | WM_SIZING => WIDGETS.with_borrow_mut(|all| {
            if let Some(item) = all.get_mut(&key) {
                item.moved = msg == WM_MOVING;
            }
        }),
        WM_EXITSIZEMOVE => {
            let moved = WIDGETS.with_borrow_mut(|all| {
                all.get_mut(&key)
                    .is_some_and(|item| std::mem::take(&mut item.moved))
            });
            if moved && GetAsyncKeyState(VK_MENU.0 as i32) >= 0 {
                snap(hwnd);
            }
        }
        WM_NCDESTROY => {
            WIDGETS.with_borrow_mut(|all| all.remove(&key));
            let _ = RemoveWindowSubclass(hwnd, Some(callback), ID);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, w, l)
}

unsafe fn snap(hwnd: HWND) {
    let mut current = RECT::default();
    if GetWindowRect(hwnd, &mut current).is_err() || IsZoomed(hwnd).as_bool() {
        return;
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
        return;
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
    let threshold = (GetDpiForWindow(hwnd) as i32 * 16 / 96).max(1);
    if let Some(r) = placement(current, &others, info.rcWork, threshold, compact) {
        let _ = SetWindowPos(
            hwnd,
            None,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
}

fn placement(
    src: RECT,
    others: &[(RECT, bool)],
    area: RECT,
    limit: i32,
    compact: bool,
) -> Option<RECT> {
    let mut best = None;
    let (sw, sh) = (src.right - src.left, src.bottom - src.top);
    for &(dst, small) in others {
        let (dw, dh) = (dst.right - dst.left, dst.bottom - dst.top);
        let (w, h) = if small || compact { (sw, sh) } else { (dw, dh) };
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
            (-1135, 420, -1200, 400),
            (-890, 742, -900, 750),
            (-890, 112, -900, 50),
        ] {
            assert_eq!(
                placement(rect(x, y, 240, 280), &[(target, false)], AREA, 16, false),
                Some(rect(a, b, 300, 350))
            );
        }
    }
    #[test]
    fn ignores_distant_corners_obstacles_and_offscreen_results() {
        let target = rect(-900, 400, 300, 350);
        for src in [rect(-583, 420, 240, 280), rect(-595, 730, 240, 280)] {
            assert_eq!(placement(src, &[(target, false)], AREA, 16, false), None);
        }
        let src = rect(-595, 420, 240, 280);
        assert_eq!(
            placement(
                src,
                &[(target, false), (rect(-450, 500, 100, 100), false)],
                AREA,
                16,
                false
            ),
            None
        );
        assert_eq!(
            placement(
                src,
                &[(target, false)],
                rect(-1600, 0, 1250, 1200),
                16,
                false
            ),
            None
        );
    }
    #[test]
    fn preserves_size_when_either_list_is_compact() {
        for (a, b) in [(true, false), (false, true)] {
            assert_eq!(
                placement(
                    rect(-590, 420, 240, 280),
                    &[(rect(-900, 400, 300, 350), b)],
                    AREA,
                    16,
                    a
                ),
                Some(rect(-600, 400, 240, 280))
            );
        }
    }
}
