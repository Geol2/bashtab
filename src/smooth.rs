//! Shapes with smooth edges, drawn with GDI+: GDI's own rounded corners show
//! steps when they are large.

use std::ptr::null_mut;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::HDC;
use windows_sys::Win32::Graphics::GdiPlus::*;

use crate::paint::*;
use crate::pdf::gdiplus;

/// Draw on `dc` with smooth edges. Whole numbers are the borders between
/// pixels, so straight sides stay sharp.
unsafe fn draw(dc: HDC, f: impl FnOnce(*mut GpGraphics)) {
    gdiplus();
    let mut g = null_mut();
    if GdipCreateFromHDC(dc, &mut g) != 0 {
        return;
    }
    GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
    GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
    f(g);
    GdipDeleteGraphics(g);
}

/// A COLORREF (0x00BBGGRR) as GDI+ wants it (0xAARRGGBB).
fn argb(c: u32) -> u32 {
    0xFF00_0000 | (c & 0xFF) << 16 | c & 0xFF00 | (c >> 16) & 0xFF
}

/// Rounded rectangle; `radius` is the radius of its corners (round_rect
/// takes the diameter).
pub(crate) unsafe fn panel(dc: HDC, r: &RECT, radius: i32, color: u32) {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let d = (radius * 2).min(w).min(h);
    if d <= 0 {
        fill(dc, r, color);
        return;
    }
    draw(dc, |g| {
        let (mut path, mut brush) = (null_mut(), null_mut());
        GdipCreatePath(FillModeAlternate, &mut path);
        GdipCreateSolidFill(argb(color), &mut brush);
        let (x2, y2) = (r.right - d, r.bottom - d);
        for (x, y, from) in [(r.left, r.top, 180.0), (x2, r.top, 270.0), (x2, y2, 0.0), (r.left, y2, 90.0)] {
            GdipAddPathArcI(path, x, y, d, d, from, 90.0);
        }
        GdipClosePathFigure(path);
        GdipFillPath(g, brush as _, path);
        GdipDeleteBrush(brush as _);
        GdipDeletePath(path);
    });
}

/// A git branch, `size` pixels square: the icon fonts have none.
pub(crate) unsafe fn branch_mark(dc: HDC, x: i32, cy: i32, size: i32, color: u32) {
    draw(dc, |g| {
        let u = size as f32 / 12.0;
        let (x, y) = (x as f32, cy as f32 - size as f32 / 2.0);
        let mut pen = null_mut();
        GdipCreatePen1(argb(color), 1.2 * u, UnitPixel, &mut pen);
        for (cx, cy) in [(3.0, 2.5), (3.0, 9.5), (9.0, 3.5)] {
            GdipDrawEllipse(g, pen, x + (cx - 1.4) * u, y + (cy - 1.4) * u, 2.8 * u, 2.8 * u);
        }
        GdipDrawLine(g, pen, x + 3.0 * u, y + 3.9 * u, x + 3.0 * u, y + 8.1 * u);
        GdipDrawBezier(
            g, pen,
            x + 9.0 * u, y + 4.9 * u, x + 9.0 * u, y + 7.4 * u,
            x + 3.0 * u, y + 5.6 * u, x + 3.0 * u, y + 8.1 * u,
        );
        GdipDeletePen(pen);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_red_and_blue() {
        assert_eq!(argb(rgb(0xF1, 0x4E, 0x32)), 0xFFF1_4E32);
    }
}
