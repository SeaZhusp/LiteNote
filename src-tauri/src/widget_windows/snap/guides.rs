//! Mouse-transparent native overlays for the modal move/resize loop.
use super::Match;
use std::cell::Cell;
use windows::{
    core::w,
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::*,
        UI::WindowsAndMessaging::*,
    },
};

thread_local! {
    static LINES: Cell<[Option<HWND>;10]> = const { Cell::new([None;10]) };
}

pub(super) fn clear() {
    let lines = LINES.replace([None; 10]);
    for line in lines.into_iter().flatten() {
        unsafe {
            let _ = DestroyWindow(line);
        }
    }
}

unsafe extern "system" fn guide_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_PAINT {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut rect = windows::Win32::Foundation::RECT::default();
        let _ = GetClientRect(hwnd, &mut rect);
        let value = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        // COLORREF is stored in BGR order. A negative value denotes a gap bar.
        if value == 0 {
            FillRect(dc, &rect, GetSysColorBrush(COLOR_HIGHLIGHT));
        } else {
            let brush = CreateSolidBrush(COLORREF(0x8726dd));
            FillRect(dc, &rect, brush);
            let _ = DeleteObject(brush.into());
        }
        if value > 0 {
            let font = CreateFontW(
                -rect.bottom * 2 / 3,
                0,
                0,
                0,
                600,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                w!("Segoe UI"),
            );
            let old = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0xffffff));
            let mut text: Vec<u16> = value.to_string().encode_utf16().collect();
            DrawTextW(
                dc,
                &mut text,
                &mut rect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            SelectObject(dc, old);
            let _ = DeleteObject(font.into());
        }
        let _ = EndPaint(hwnd, &ps);
        return LRESULT(0);
    }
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

pub(super) unsafe fn show(owner: HWND, hit: Match, dpi: i32) {
    let mut lines = LINES.get();
    let px = |v: i32| ((v * dpi + 48) / 96).max(1);
    let thickness = px(2);
    let mut overlays = [None; 10];
    for (slot, segment) in overlays.iter_mut().zip(guide_segments(hit, thickness)) {
        *slot = segment.map(|rect| (rect, 0isize));
    }
    for (axis, gap) in hit.gaps.iter().enumerate() {
        let Some(gap) = gap else {
            continue;
        };
        for (i, (a, b)) in gap.spans.into_iter().enumerate() {
            if b <= a {
                continue;
            }
            let slot = 2 + axis * 4 + i * 2;
            let mid = a + (b - a) / 2;
            let c = gap.cross;
            let (bar, label) = if axis == 0 {
                (
                    (a, c, b - a, px(1)),
                    (mid - px(16), c - px(21), px(32), px(18)),
                )
            } else {
                (
                    (c, a, px(1), b - a),
                    (c + px(3), mid - px(9), px(32), px(18)),
                )
            };
            overlays[slot] = Some((bar, -1));
            overlays[slot + 1] = Some((label, (((b - a) * 96 + dpi / 2) / dpi).max(1) as isize));
        }
    }
    for (slot, segment) in lines.iter_mut().zip(overlays) {
        if let Some(((x, y, w, h), value)) = segment {
            if slot.is_none() {
                *slot = create(owner, if value == 0 { 235 } else { 245 });
            }
            if let Some(line) = *slot {
                if GetWindowLongPtrW(line, GWLP_USERDATA) != value {
                    SetWindowLongPtrW(line, GWLP_USERDATA, value);
                    let _ = InvalidateRect(Some(line), None, false);
                }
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
                if y != hit.bounds.bottom {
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
                if x != hit.bounds.right {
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
        gaps: [None; 2],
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
