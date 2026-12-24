//! Dragging a tab: reordering, or dropping it into another tab as a pane.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::layout::*;
use crate::paint::*;
use crate::tabs::*;
use crate::win::*;

/// A tab being dragged to a new position.
pub(crate) struct Drag {
    pub(crate) idx: usize,  // current index of the dragged tab
    pub(crate) grab: i32,   // cursor x minus the tab's left edge at press
    pub(crate) start: (i32, i32), // cursor at press
    pub(crate) x: i32,      // latest cursor x
    pub(crate) moving: bool, // past the drag threshold
    // The tab that was showing before the press (by its first pane's pid,
    // since indices shift while tabs move): dragging down onto the terminal
    // shows it again, and dropping there splits it with the dragged tab.
    pub(crate) into: Option<u32>,
    pub(crate) drop: Option<usize>, // pane index the dragged panes would be inserted at
}

/// Where tab `i` is drawn: its slot, or under the cursor while dragged.
pub(crate) fn drawn_tab_rect(i: usize) -> RECT {
    let r = tab_rect(i);
    match &app().drag {
        Some(d) if d.moving && d.idx == i => {
            let (first, last) = strip().drag_range(i);
            let left = (d.x - d.grab).clamp(first, last);
            RECT { left, right: left + (r.right - r.left), ..r }
        }
        _ => r,
    }
}

/// Follow the cursor while dragging a tab, moving it to the slot under
/// its center; below the tab bar, offer to split the tab shown before.
pub(crate) fn drag_tab(x: i32, y: i32) {
    let a = app();
    let n = a.tabs.len();
    let Some(d) = a.drag.as_mut() else { return };
    if d.idx >= n {
        return; // the tab exited mid-drag; poll() already ended the drag
    }
    d.x = x;
    if y >= bar_h() + scale(8) {
        drag_into(x, y);
        return;
    }
    if d.drop.take().is_some() {
        // back in the tab bar: show the dragged tab again
        drop_overlay(None);
        a.active = d.idx;
        layout();
    }
    let s = strip();
    let to_row = s.rows > 1 && (y - d.start.1).abs() >= scale(6);
    if !d.moving && (x - d.start.0).abs() < scale(6) && !to_row {
        return;
    }
    d.moving = true;
    let target = drag_slot(d.idx, x - d.grab + s.w / 2, y);
    if target != d.idx {
        let tab = a.tabs.remove(d.idx);
        a.tabs.insert(target, tab);
        d.idx = target;
        a.active = target;
        reveal_tab(target); // held past the end of a long row, it scrolls
    }
    refresh();
}

/// Index of the tab whose first pane is process `pid`.
fn tab_by_pid(pid: u32) -> Option<usize> {
    app().tabs.iter().position(|t| t.panes.first().is_some_and(|p| p.child.id() == pid))
}

/// The dragged tab is over the terminal area: show the tab it can join and
/// where its panes would go (left or right half of the pane under the cursor).
fn drag_into(x: i32, y: i32) {
    let a = app();
    let Some(d) = a.drag.as_mut() else { return };
    let target = d.into.and_then(tab_by_pid).filter(|&t| t != d.idx);
    let fits = |t: usize| {
        let moving = a.tabs[d.idx].panes.len();
        moving > 0 && a.tabs[t].panes.len() + moving <= MAX_PANES
    };
    let Some(t) = target.filter(|&t| fits(t)) else {
        d.drop = None;
        drop_overlay(None);
        return;
    };
    d.moving = true;
    if a.active != t {
        a.active = t;
        layout();
        refresh();
    }
    let rects = pane_rects(&a.tabs[t], &term_area(), pane_gap());
    let Some((j, r)) = rects.iter().enumerate().find(|(_, r)| inside(r, x, y)) else { return };
    let mid = (r.left + r.right) / 2;
    let (pos, half) = if x < mid {
        (j, RECT { right: mid, ..*r })
    } else {
        (j + 1, RECT { left: mid, ..*r })
    };
    d.drop = Some(pos);
    drop_overlay(Some(half));
}

/// Move the dragged tab's panes into the tab it was dropped on.
pub(crate) fn drop_tab() {
    let a = app();
    let Some(d) = a.drag.take() else { return };
    drop_overlay(None);
    let (Some(pos), Some(t)) = (d.drop, d.into.and_then(tab_by_pid)) else { return };
    if t == d.idx || d.idx >= a.tabs.len() {
        return;
    }
    let moved: Vec<Pane> = a.tabs[d.idx].panes.drain(..).collect();
    let count = moved.len();
    let target = &mut a.tabs[t];
    let pos = pos.min(target.panes.len());
    for (k, p) in moved.into_iter().enumerate() {
        target.panes.insert(pos + k, p);
    }
    target.focus = pos;
    a.tabs.remove(d.idx);
    a.active = if d.idx < t { t - 1 } else { t };
    dlog(&format!("dropped {count} pane(s) into tab {} at {pos}", a.active));
    layout();
    focus_active();
    refresh();
}

/// Translucent accent box over the terminal marking where a dropped tab
/// goes; it has to be its own window to show above the mintty children.
pub(crate) fn drop_overlay(r: Option<RECT>) {
    static mut OVERLAY: HWND = null_mut();
    unsafe {
        let a = app();
        let Some(r) = r else {
            if !OVERLAY.is_null() {
                ShowWindow(OVERLAY, SW_HIDE);
            }
            return;
        };
        if OVERLAY.is_null() {
            let hinst = GetModuleHandleW(null());
            let class = wide("BashtabDrop");
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: hinst,
                hbrBackground: CreateSolidBrush(C_ACCENT),
                lpszClassName: class.as_ptr(),
                ..zeroed()
            };
            RegisterClassExW(&wc);
            let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            OVERLAY = CreateWindowExW(ex, class.as_ptr(), null(), WS_POPUP, 0, 0, 0, 0, a.main, null_mut(), hinst, null());
            if OVERLAY.is_null() {
                return;
            }
            SetLayeredWindowAttributes(OVERLAY, 0, 70, LWA_ALPHA);
        }
        let mut tl = POINT { x: r.left, y: r.top };
        ClientToScreen(a.main, &mut tl);
        let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        SetWindowPos(OVERLAY, HWND_TOP, tl.x, tl.y, r.right - r.left, r.bottom - r.top, flags);
    }
}
