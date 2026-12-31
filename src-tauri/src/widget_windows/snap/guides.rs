//! Mouse-transparent native overlays for the modal move/resize loop.
use super::Match;
use std::cell::Cell;
use windows::{
    core::w,
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::*,
        UI::WindowsAndMessaging::*,
    },
};

thread_local! {
    static REVISION: Cell<u64> = const { Cell::new(0) };
    static LINES: Cell<[Option<HWND>;10]> = const { Cell::new([None;10]) };
}

// Creating or positioning an HWND can pump nested messages. A nested show or
// clear supersedes the outer update, which must never overwrite newer handles.
fn next_revision() -> u64 {
    let revision = REVISION.get().wrapping_add(1);
    REVISION.set(revision);
    revision
}

pub(super) fn clear() {
    next_revision();
    let lines = LINES.replace([None; 10]);
    for line in lines.into_iter().flatten() {
        unsafe {
            let _ = DestroyWindow(line);
        }
    }
}

unsafe extern "system" fn guide_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_TIMER && w.0 == 1 {
        // Recover if a cancelled move never sent its final WM_EXITSIZEMOVE.
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(GetWindowThreadProcessId(hwnd, None), &mut info).is_ok()
            && !info.flags.contains(GUI_INMOVESIZE)
        {
            let _ = DestroyWindow(hwnd);
        }
        return LRESULT(0);
    }
    if msg == WM_NCDESTROY {
        let mut lines = LINES.get();
        for slot in &mut lines {
            if *slot == Some(hwnd) {
                *slot = None;
            }
        }
        LINES.set(lines);
    }
    DefWindowProcW(hwnd, msg, w, l)
}

// The native move loop can defer WM_PAINT for transparent sibling windows.
// Submit a complete bitmap with its screen position in one compositor update.
unsafe fn render(hwnd: HWND, (x, y, width, height): (i32, i32, i32, i32), value: isize) -> bool {
    let screen = GetDC(None);
    if screen.is_invalid() {
        return false;
    }
    let dc = CreateCompatibleDC(Some(screen));
    let bitmap = CreateCompatibleBitmap(screen, width, height);
    ReleaseDC(None, screen);
    let mut painted = false;
    if !dc.is_invalid() && !bitmap.is_invalid() {
        let previous = SelectObject(dc, bitmap.into());
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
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
        let blend = BLENDFUNCTION {
            SourceConstantAlpha: if value == 0 { 235 } else { 245 },
            ..Default::default()
        };
        painted = UpdateLayeredWindow(
            hwnd,
            None,
            Some(&POINT { x, y }),
            Some(&SIZE {
                cx: width,
                cy: height,
            }),
            Some(dc),
            Some(&POINT::default()),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )
        .is_ok();
        SelectObject(dc, previous);
    }
    if !bitmap.is_invalid() {
        let _ = DeleteObject(bitmap.into());
    }
    if !dc.is_invalid() {
        let _ = DeleteDC(dc);
    }
    painted
}

unsafe fn create(owner: HWND) -> Option<HWND> {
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
    CreateWindowExW(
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
    .ok()
}

pub(super) unsafe fn show(owner: HWND, hit: Match, dpi: i32) {
    let revision = next_revision();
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
    for (i, segment) in overlays.into_iter().enumerate() {
        if REVISION.get() != revision {
            return;
        }
        let mut line = LINES.get()[i];
        if let Some((rect, value)) = segment {
            if line.is_none() {
                line = create(owner);
                if REVISION.get() != revision {
                    if let Some(h) = line {
                        let _ = DestroyWindow(h);
                    }
                    return;
                }
                let mut slots = LINES.get();
                slots[i] = line;
                LINES.set(slots);
            }
            if let Some(line) = line {
                SetTimer(Some(line), 1, 900, None);
                if !render(line, rect, value) {
                    let _ = DestroyWindow(line);
                    continue;
                }
                if REVISION.get() != revision {
                    return;
                }
                SetWindowLongPtrW(line, GWLP_USERDATA, value);
                let _ = SetWindowPos(
                    line,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
        } else if let Some(line) = line {
            let _ = DestroyWindow(line);
        }
    }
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
