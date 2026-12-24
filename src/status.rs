//! The status bar: CPU, memory, disk and clock.

use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::time::Instant;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Threading::*;

use crate::app::*;
use crate::paint::*;
use crate::win::*;

/// Frequently used commands beside a terminal tab: click runs one in it.
#[derive(Default)]
pub(crate) struct Stats {
    pub(crate) at: Option<Instant>,
    idle: u64, // previous GetSystemTimes totals, for the CPU delta
    pub(crate) total: u64,
    cpu: Option<u32>, // percent busy since the previous sample
    mem_used: u64,
    mem_total: u64,
    disk_free: u64, // system drive
    disk_total: u64,
}

fn ft(f: &FILETIME) -> u64 {
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}

pub(crate) fn sample_stats() {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let st = &mut app().stats;
    unsafe {
        let (mut idle, mut kernel, mut user): (FILETIME, FILETIME, FILETIME) = (zeroed(), zeroed(), zeroed());
        if GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0 {
            // kernel time includes idle time
            let (idle, total) = (ft(&idle), ft(&kernel) + ft(&user));
            if st.total != 0 && total > st.total {
                let busy = (total - st.total).saturating_sub(idle - st.idle.min(idle));
                st.cpu = Some((busy * 100 / (total - st.total)).min(100) as u32);
            }
            st.idle = idle;
            st.total = total;
        }
        let mut m: MEMORYSTATUSEX = zeroed();
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut m) != 0 {
            st.mem_total = m.ullTotalPhys;
            st.mem_used = m.ullTotalPhys - m.ullAvailPhys;
        }
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()) + "\\";
        let (mut free, mut total) = (0u64, 0u64);
        if GetDiskFreeSpaceExW(wide(&drive).as_ptr(), &mut free, &mut total, null_mut()) != 0 {
            st.disk_free = free;
            st.disk_total = total;
        }
    }
    st.at = Some(Instant::now());
}

fn gb(b: u64) -> f64 {
    b as f64 / (1u64 << 30) as f64
}

/// Green, then amber, then red as `pct` climbs.
fn load_color(pct: u32) -> u32 {
    match pct {
        0..=69 => rgb(35, 209, 139),
        70..=89 => rgb(240, 180, 60),
        _ => rgb(240, 80, 70),
    }
}

/// "label  [meter] value" items left to right, a clock on the right.
pub(crate) unsafe fn paint_status(dc: HDC, r: &RECT) {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    let a = app();
    fill(dc, r, C_BAR);
    fill(dc, &RECT { bottom: r.top + 1, ..*r }, C_SEP);
    let st = &a.stats;
    let mut x = r.left + scale(12);
    let cy = (r.top + r.bottom) / 2 + 1;
    let width = |s: &str| {
        let w: Vec<u16> = s.encode_utf16().collect();
        let old = SelectObject(dc, a.fonts.small as _);
        let mut m = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        DrawTextW(dc, w.as_ptr() as _, w.len() as i32, &mut m, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(dc, old);
        m.right - m.left
    };
    let mut item = |label: &str, pct: Option<u32>, value: String| {
        let lw = width(label);
        text(dc, a.fonts.small, label, &RECT { left: x, right: x + lw, ..*r }, C_DIM, ONE_LINE);
        x += lw + scale(6);
        if let Some(p) = pct {
            let w = scale(44);
            let bar = RECT { left: x, top: cy - scale(3), right: x + w, bottom: cy + scale(3) };
            round_rect(dc, &bar, scale(6), C_HOVER, None);
            let fillw = (w * p.min(100) as i32 / 100).max(if p > 0 { scale(3) } else { 0 });
            if fillw > 0 {
                round_rect(dc, &RECT { right: x + fillw, ..bar }, scale(6), load_color(p), None);
            }
            x += w + scale(6);
        }
        let vr = RECT { left: x, right: x + width(&value), ..*r };
        text(dc, a.fonts.small, &value, &vr, C_TEXT, ONE_LINE);
        x = vr.right + scale(18);
    };
    item("CPU", st.cpu, st.cpu.map_or("—".into(), |c| format!("{c}%")));
    if st.mem_total > 0 {
        let p = (st.mem_used * 100 / st.mem_total) as u32;
        item("메모리", Some(p), format!("{:.1} / {:.1} GB", gb(st.mem_used), gb(st.mem_total)));
    }
    if st.disk_total > 0 {
        let used = st.disk_total - st.disk_free;
        let p = (used * 100 / st.disk_total) as u32;
        let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        item(&format!("디스크 {drive}"), Some(p), format!("{:.0} GB 남음", gb(st.disk_free)));
    }
    let mut t = zeroed();
    GetLocalTime(&mut t);
    let (h, ampm) = match t.wHour {
        0 => (12, "오전"),
        h @ 1..=11 => (h, "오전"),
        12 => (12, "오후"),
        h => (h - 12, "오후"),
    };
    let clock = RECT { left: r.right - scale(120), right: r.right - scale(12), ..*r };
    text(dc, a.fonts.small, &format!("{ampm} {h}:{:02}", t.wMinute), &clock, C_DIM, DT_RIGHT | ONE_LINE);
}
