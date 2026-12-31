//! Mouse-transparent native overlays for the modal move/resize loop.
use super::Match;
use std::cell::Cell;
use windows::{
    core::w,
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{GetSysColorBrush, COLOR_HIGHLIGHT},
        UI::WindowsAndMessaging::*,
    },
};

thread_local! {
    static PREVIEW: Cell<Option<HWND>> = const { Cell::new(None) };
    static LINES: Cell<[Option<HWND>;2]> = const { Cell::new([None;2]) };
}

pub(super) fn clear() {
    hide_preview();
    let lines = LINES.replace([None; 2]);
    for line in lines.into_iter().flatten() {
        unsafe {
            let _ = DestroyWindow(line);
        }
    }
}

unsafe extern "system" fn guide_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, msg, w, l)
}

unsafe fn create(owner: HWND, alpha: u8) -> Option<HWND> {
    let instance = HINSTANCE(GetWindowLongPtrW(owner, GWLP_HINSTANCE) as *mut _);
    let class = w!("LiteNoteSizeGuide");
    static REGISTER: std::sync::Once = std::sync::Once::new();
    REGISTER.call_once(|| {
        RegisterClassW(&WNDCLASSW {
            lpszClassName: class,
            hInstance: instance,
            lpfnWndProc: Some(guide_proc),
            hbrBackground: GetSysColorBrush(COLOR_HIGHLIGHT),
            ..Default::default()
        });
    });
    let line = CreateWindowExW(
        WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
        class,
        w!(""),
        WS_POPUP,
        0,
        0,
        0,
        0,
        Some(owner),
        None,
        Some(instance),
        None,
    )
    .ok()?;
    let _ = SetLayeredWindowAttributes(line, Default::default(), alpha, LWA_ALPHA);
    Some(line)
}

fn hide_preview() {
    if let Some(h) = PREVIEW.take() {
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
}

pub(super) unsafe fn show(owner: HWND, hit: Match, dpi: i32, moving: bool) {
    if moving {
        if let Some(h) = PREVIEW.get().or_else(|| create(owner, 62)) {
            PREVIEW.set(Some(h));
            let r = hit.bounds;
            let _ = SetWindowPos(
                h,
                Some(HWND_TOPMOST),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    } else {
        hide_preview();
    }
    let mut lines = LINES.get();
    let thickness = (2 * dpi / 96).max(2);
    let segments = guide_segments(hit, thickness);
    for (slot, segment) in lines.iter_mut().zip(segments) {
        if let Some((x, y, w, h)) = segment {
            if slot.is_none() {
                *slot = create(owner, 235);
            }
            if let Some(line) = *slot {
                let _ = SetWindowPos(
                    line,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        } else if let Some(line) = slot.take() {
            let _ = DestroyWindow(line);
        }
    }
    LINES.set(lines);
}

fn guide_segments(hit: Match, thickness: i32) -> [Option<(i32, i32, i32, i32)>; 2] {
    [
        hit.horizontal.map(|(start, end, y)| {
            (
                start,
                if y == hit.bounds.top {
                    y
                } else {
                    y - thickness
                },
                end - start,
                thickness,
            )
        }),
        hit.vertical.map(|(start, end, x)| {
            (
                if x == hit.bounds.left {
                    x
                } else {
                    x - thickness
                },
                start,
                thickness,
                end - start,
            )
        }),
    ]
}

#[test]
fn guides_span_both_windows_on_the_dragged_edges() {
    let mut hit = Match {
        bounds: windows::Win32::Foundation::RECT {
            left: 350,
            top: 30,
            right: 650,
            bottom: 430,
        },
        horizontal: Some((10, 650, 430)),
        vertical: Some((10, 430, 650)),
    };
    assert_eq!(
        guide_segments(hit, 2),
        [Some((10, 428, 640, 2)), Some((648, 10, 2, 420))]
    );
    hit.horizontal = Some((10, 650, 30));
    hit.vertical = Some((10, 430, 350));
    assert_eq!(
        guide_segments(hit, 2),
        [Some((10, 30, 640, 2)), Some((350, 10, 2, 420))]
    );
}
