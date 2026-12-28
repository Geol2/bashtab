//! The status bar: CPU, memory, disk and clock.

use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
use windows_sys::Win32::System::Diagnostics::Debug::{SetThreadErrorMode, SEM_FAILCRITICALERRORS};
use windows_sys::Win32::System::Threading::*;

use crate::app::*;
use crate::paint::*;
use crate::win::*;

/// The latest measurements.
#[derive(Default)]
pub(crate) struct Stats {
    pub(crate) at: Option<Instant>,
    idle: u64, // previous GetSystemTimes totals, for the CPU delta
    pub(crate) total: u64,
    cpu: Option<u32>, // percent busy since the previous sample
    mem_used: u64,
    mem_total: u64,
    disks_at: Option<Instant>,
}

#[derive(Clone)]
struct Disk {
    name: String, // "C:"
    free: u64,
    total: u64,
}

impl Disk {
    fn percent(&self) -> u32 {
        ((self.total - self.free.min(self.total)) as u128 * 100 / self.total.max(1) as u128) as u32
    }
}

/// Filled by a worker thread: a sleeping external disk can take seconds to
/// answer, and the window must not wait for it.
static DISKS: Mutex<Vec<Disk>> = Mutex::new(Vec::new());
static READING: AtomicBool = AtomicBool::new(false);
const DISKS_EVERY: Duration = Duration::from_secs(5);

// not exported without another windows-sys feature
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;

/// Drives in the GetLogicalDrives mask, the system drive first.
fn drive_order(mask: u32, system: &str) -> Vec<String> {
    let mut names: Vec<String> = (0..26u8).filter(|i| mask & (1 << i) != 0).map(|i| format!("{}:", (b'A' + i) as char)).collect();
    names.sort_by_key(|n| !n.eq_ignore_ascii_case(system)); // stable: the rest stay in order
    names
}

/// Built-in and USB disks. Not network drives: one that is offline would
/// hold up the others.
fn read_disks() -> Vec<Disk> {
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    let read = |name: String| unsafe {
        let root = wide(&format!("{name}\\"));
        if !matches!(GetDriveTypeW(root.as_ptr()), DRIVE_FIXED | DRIVE_REMOVABLE) {
            return None;
        }
        let (mut free, mut total) = (0u64, 0u64);
        // fails for a card reader without a card
        let ok = GetDiskFreeSpaceExW(root.as_ptr(), &mut free, &mut total, null_mut()) != 0;
        (ok && total > 0).then_some(Disk { name, free, total })
    };
    unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, null_mut()) }; // no "insert a disk" window
    drive_order(unsafe { GetLogicalDrives() }, &system).into_iter().filter_map(read).collect()
}

fn update_disks() {
    if READING.swap(true, Ordering::Relaxed) {
        return; // still waiting for a slow one
    }
    std::thread::spawn(|| {
        let disks = read_disks();
        *DISKS.lock().unwrap() = disks; // painted with the next sample
        READING.store(false, Ordering::Relaxed);
    });
}

fn ft(f: &FILETIME) -> u64 {
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}

pub(crate) fn sample_stats() {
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
    }
    if st.disks_at.is_none_or(|t| t.elapsed() >= DISKS_EVERY) {
        st.disks_at = Some(Instant::now());
        update_disks();
    }
    st.at = Some(Instant::now());
}

fn gb(b: u64) -> f64 {
    b as f64 / (1u64 << 30) as f64
}

fn size(b: u64) -> String {
    let n = gb(b);
    if n > 1000.0 { format!("{:.1} TB", n / 1024.0) } else { format!("{n:.0} GB") }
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
    let mut t = zeroed();
    GetLocalTime(&mut t);
    let (h, ampm) = match t.wHour {
        0 => (12, "오전"),
        h @ 1..=11 => (h, "오전"),
        12 => (12, "오후"),
        h => (h - 12, "오후"),
    };
    let clock = format!("{ampm} {h}:{:02}", t.wMinute);
    let clock_left = r.right - scale(12) - width(&clock);
    text(dc, a.fonts.small, &clock, &RECT { left: clock_left, right: r.right - scale(12), ..*r }, C_DIM, DT_RIGHT | ONE_LINE);

    let (space, meter, gap) = (scale(6), scale(44), scale(18));
    // width of an item with the gap after it
    let item_w = |label: &str, bar: bool, value: &str| width(label) + space + if bar { meter + space } else { 0 } + width(value) + gap;
    let mut item = |label: &str, pct: Option<u32>, value: &str, color: u32| {
        let lw = width(label);
        text(dc, a.fonts.small, label, &RECT { left: x, right: x + lw, ..*r }, C_DIM, ONE_LINE);
        x += lw + space;
        if let Some(p) = pct {
            let bar = RECT { left: x, top: cy - scale(3), right: x + meter, bottom: cy + scale(3) };
            round_rect(dc, &bar, scale(6), C_HOVER, None);
            let fillw = (meter * p.min(100) as i32 / 100).max(if p > 0 { scale(3) } else { 0 });
            if fillw > 0 {
                round_rect(dc, &RECT { right: x + fillw, ..bar }, scale(6), load_color(p), None);
            }
            x += meter + space;
        }
        let vr = RECT { left: x, right: x + width(value), ..*r };
        text(dc, a.fonts.small, value, &vr, color, ONE_LINE);
        x = vr.right + gap;
        x
    };
    let mut left = item("CPU", st.cpu, &st.cpu.map_or("—".into(), |c| format!("{c}%")), C_TEXT);
    if st.mem_total > 0 {
        let p = (st.mem_used * 100 / st.mem_total) as u32;
        left = item("메모리", Some(p), &format!("{:.1} / {:.1} GB", gb(st.mem_used), gb(st.mem_total)), C_TEXT);
    }
    let disks = DISKS.lock().unwrap().clone();
    let full = |d: &Disk| (format!("디스크 {}", d.name), format!("{} 남음", size(d.free)));
    let short = |d: &Disk| (d.name.clone(), size(d.free));
    let widths = |bar: bool, texts: &dyn Fn(&Disk) -> (String, String)| -> Vec<i32> {
        disks.iter().map(texts).map(|(l, v)| item_w(&l, bar, &v)).collect()
    };
    let (compact, n) = fit(&widths(true, &full), &widths(false, &short), clock_left - left, width("+99") + gap);
    for d in &disks[..n] {
        let p = d.percent();
        if compact {
            let (label, value) = short(d);
            item(&label, None, &value, load_color(p));
        } else {
            let (label, value) = full(d);
            item(&label, Some(p), &value, C_TEXT);
        }
    }
    if n > 0 && n < disks.len() {
        item(&format!("+{}", disks.len() - n), None, "", C_DIM);
    }
}

/// How to show the disks in `room` pixels: whether in the short form, and how
/// many of them. `more` is the width of the "+2" after a list cut short.
fn fit(full: &[i32], short: &[i32], room: i32, more: i32) -> (bool, usize) {
    if full.iter().sum::<i32>() <= room {
        return (false, full.len());
    }
    if short.iter().sum::<i32>() <= room {
        return (true, short.len());
    }
    let mut used = more;
    let n = short.iter().take_while(|w| {
        used += **w;
        used <= room
    });
    (true, n.count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disks_get_shorter_before_any_is_left_out() {
        let (full, short) = ([100, 100, 100], [40, 40, 40]);
        assert_eq!(fit(&full, &short, 300, 20), (false, 3));
        assert_eq!(fit(&full, &short, 299, 20), (true, 3));
        assert_eq!(fit(&full, &short, 120, 20), (true, 3));
        assert_eq!(fit(&full, &short, 119, 20), (true, 2));
        assert_eq!(fit(&full, &short, 59, 20), (true, 0));
        assert_eq!(fit(&full, &short, -50, 20), (true, 0));
        assert_eq!(fit(&[], &[], 10, 20), (false, 0));
    }

    #[test]
    fn system_drive_comes_first() {
        assert_eq!(drive_order(0b11100, "D:"), ["D:", "C:", "E:"]);
        assert_eq!(drive_order(0b00100, "C:"), ["C:"]);
        assert_eq!(drive_order(0, "C:"), Vec::<String>::new());
    }

    #[test]
    fn reads_the_disks_of_this_pc() {
        let disks = read_disks();
        let system = std::env::var("SystemDrive").unwrap();
        assert_eq!(disks[0].name, system);
        assert!(disks.iter().all(|d| d.total > 0 && d.free <= d.total && d.percent() <= 100));
    }

    #[test]
    fn writes_disk_sizes() {
        assert_eq!([size(0), size(14 << 30), size(1000 << 30), size(1536 << 30)], ["0 GB", "14 GB", "1000 GB", "1.5 TB"]);
    }
}
