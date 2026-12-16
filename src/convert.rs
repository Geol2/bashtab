//! Images to one TIFF (a page per image, every page of a multi-page TIFF),
//! and images to JPG files (one per image, one per page of a multi-page
//! TIFF). Reading is shared with `pdf`: what a file is comes from its bytes,
//! GDI+ reads the usual formats and WIC the rest. Writing uses GDI+'s
//! encoders.
//!
//! A page that GDI+ opened, that has no EXIF turn and no transparency, and
//! whose pixel format the encoders take, is handed to the encoder as it is:
//! a 1-bit fax page stays 1-bit, a grayscale scan stays 8-bit, and the
//! resolution (DPI) goes along. Anything else is decoded to RGB on white,
//! turned upright, and encoded from a 24-bit bitmap.

use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::core::GUID;
use windows_sys::Win32::Graphics::GdiPlus::{
    ColorPalette, EncoderCompression, EncoderParameter, EncoderParameterValueTypeLong, EncoderParameters, EncoderQuality,
    EncoderSaveFlag, EncoderValueCompressionCCITT4, EncoderValueCompressionLZW, EncoderValueFlush,
    EncoderValueFrameDimensionPage, EncoderValueMultiFrame, GdipBitmapSetResolution, GdipCloneBitmapAreaI,
    GdipCreateBitmapFromScan0, GdipGetImageEncoders, GdipGetImageEncodersSize, GdipGetImageHeight,
    GdipGetImageHorizontalResolution, GdipGetImagePalette, GdipGetImagePaletteSize, GdipGetImagePixelFormat,
    GdipGetImageVerticalResolution, GdipGetImageWidth, GdipSaveAdd, GdipSaveAddImage, GdipSaveImageToFile, GpBitmap,
    GpImage, ImageCodecInfo, PixelFormatAlpha, PixelFormatIndexed, PixelFormatPAlpha,
};

use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS};
use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};

use crate::pdf::{self, Image, Kind, GP_OK};

const PIXEL_FORMAT_1BPP_INDEXED: i32 = 0x0003_0101;
const PIXEL_FORMAT_4BPP_INDEXED: i32 = 0x0003_0402;
const PIXEL_FORMAT_8BPP_INDEXED: i32 = 0x0003_0803;
const PIXEL_FORMAT_24BPP_RGB: i32 = 0x0002_1808;
const JPEG_QUALITY: u32 = 90;

// ---- reading pages -----------------------------------------------------------

/// A page ready for an encoder: a frame of an image file as GDI+ opened it,
/// or a 24-bit bitmap over our own pixels (`_pixels` must outlive `img`,
/// which reads them in place; fields drop in order, so it does).
struct Bitmap {
    img: Image,
    _pixels: Vec<u8>,
}

fn pixel_format(img: &Image) -> i32 {
    let mut f = 0;
    unsafe { GdipGetImagePixelFormat(img.0, &mut f) };
    f
}

fn size(img: &Image) -> (u32, u32) {
    let (mut w, mut h) = (0u32, 0u32);
    unsafe {
        GdipGetImageWidth(img.0, &mut w);
        GdipGetImageHeight(img.0, &mut h);
    }
    (w, h)
}

/// Horizontal and vertical DPI, if the image says.
fn resolution(img: &Image) -> Option<(f32, f32)> {
    let (mut x, mut y) = (0f32, 0f32);
    let ok = unsafe { GdipGetImageHorizontalResolution(img.0, &mut x) == GP_OK && GdipGetImageVerticalResolution(img.0, &mut y) == GP_OK };
    (ok && x > 0.0 && y > 0.0).then_some((x, y))
}

/// Whether the active frame has see-through pixels: an alpha channel, or a
/// palette with a transparent color (GIF, 8-bit PNG).
fn has_alpha(img: &Image) -> bool {
    let f = pixel_format(img) as u32;
    if f & (PixelFormatAlpha | PixelFormatPAlpha) != 0 {
        return true;
    }
    if f & PixelFormatIndexed == 0 {
        return false;
    }
    unsafe {
        let mut bytes = 0i32;
        if GdipGetImagePaletteSize(img.0, &mut bytes) != GP_OK || bytes < size_of::<ColorPalette>() as i32 {
            return false;
        }
        let mut buf = vec![0u32; (bytes as usize).div_ceil(4)];
        let pal = buf.as_mut_ptr() as *mut ColorPalette;
        if GdipGetImagePalette(img.0, pal, bytes) != GP_OK {
            return false;
        }
        let count = ((*pal).Count as usize).min(buf.len().saturating_sub(2));
        buf[2..2 + count].iter().any(|argb| argb >> 24 != 0xFF)
    }
}

/// Whether the active frame can go to the encoders unchanged.
fn keeps_as_is(img: &Image, orientation: u16) -> bool {
    orientation == 1
        && matches!(
            pixel_format(img),
            PIXEL_FORMAT_1BPP_INDEXED | PIXEL_FORMAT_4BPP_INDEXED | PIXEL_FORMAT_8BPP_INDEXED | PIXEL_FORMAT_24BPP_RGB
        )
        && !has_alpha(img)
}

/// A 24-bit GDI+ bitmap of `rgb` (w x h, 3 bytes a pixel, no padding) at
/// `dpi`. GDI+ keeps rows 4-byte aligned and in BGR order: done in place
/// when rows need no padding, else in one pass into a padded copy, with
/// `rgb` freed right after.
fn bitmap(mut rgb: Vec<u8>, w: u32, h: u32, dpi: (f32, f32)) -> Result<Bitmap, String> {
    let row = w as usize * 3;
    let stride = (row + 3) & !3;
    let mut px = if stride == row {
        rgb.chunks_exact_mut(3).for_each(|p| p.swap(0, 2));
        rgb
    } else {
        let mut v = vec![0u8; stride * h as usize];
        for (dst, src) in v.chunks_exact_mut(stride).zip(rgb.chunks_exact(row)) {
            for (d, s) in dst.chunks_exact_mut(3).zip(src.chunks_exact(3)) {
                d.copy_from_slice(&[s[2], s[1], s[0]]);
            }
        }
        drop(rgb);
        v
    };
    let mut bmp: *mut GpBitmap = null_mut();
    let st = unsafe { GdipCreateBitmapFromScan0(w as i32, h as i32, stride as i32, PIXEL_FORMAT_24BPP_RGB, px.as_mut_ptr(), &mut bmp) };
    if st != GP_OK || bmp.is_null() {
        return Err(format!("그림을 만들 수 없어요 (GDI+ 오류 {st})"));
    }
    unsafe { GdipBitmapSetResolution(bmp, dpi.0, dpi.1) };
    Ok(Bitmap { img: Image(bmp as *mut GpImage), _pixels: px })
}

/// The active frame of `img` as a 24-bit bitmap on white, turned upright
/// from EXIF `orientation`, keeping its resolution.
fn rgb_bitmap(img: &Image, orientation: u16) -> Result<Bitmap, String> {
    let (rgb, w, h) = pdf::frame_rgb(img)?;
    let (mut dx, mut dy) = resolution(img).unwrap_or((96.0, 96.0));
    let (rgb, w, h) = if orientation == 1 {
        (rgb, w, h)
    } else {
        let turned = pdf::orient(&rgb, w, h, orientation);
        drop(rgb); // never hold the stored and the turned pixels past this
        turned
    };
    if orientation >= 5 {
        std::mem::swap(&mut dx, &mut dy); // turned a quarter: so are the axes
    }
    bitmap(rgb, w, h, (dx, dy))
}

/// Every page `path` gives, in order, handed to `each` with its index and
/// the page count: each page of a multi-page TIFF, the first frame of
/// anything else. Only the current page is decoded at a time.
fn each_page(path: &Path, each: &mut dyn FnMut(&Image, u32, u32) -> Result<(), String>) -> Result<(), String> {
    let kind = match pdf::sniff_file(path) {
        Ok(Some(kind)) => kind,
        Ok(None) => return Err(format!("이미지 파일이 아니에요: {}", path.display())),
        Err(e) => return Err(format!("파일을 읽을 수 없어요 ({e}): {}", path.display())),
    };
    if !kind.gdiplus() {
        return page_with_wic(path, false, each);
    }
    let img = match pdf::open(path) {
        Ok(img) => img,
        // GDI+ turned it down (an unusual variant): WIC may still read it,
        // every page of a TIFF
        Err(e) => return page_with_wic(path, kind == Kind::Tiff, each).map_err(|_| e),
    };
    let (dim, frames) = pdf::page_frames(&img);
    let fail = |e: String| if e.contains(&path.display().to_string()) { e } else { format!("{e}: {}", path.display()) };
    for f in 0..frames {
        if frames > 1 {
            pdf::select_page(&img, &dim, f).map_err(fail)?;
        }
        let turn = pdf::orientation(&img); // each TIFF page has its own
        if keeps_as_is(&img, turn) {
            let (w, h) = size(&img);
            pdf::check_size(w, h).map_err(fail)?;
            each(&img, f, frames).map_err(fail)?;
        } else {
            let page = rgb_bitmap(&img, turn).map_err(fail)?;
            each(&page.img, f, frames).map_err(fail)?;
        }
    }
    Ok(())
}

/// Pages through WIC: every frame if `all_pages`, else the first.
fn page_with_wic(path: &Path, all_pages: bool, each: &mut dyn FnMut(&Image, u32, u32) -> Result<(), String>) -> Result<(), String> {
    pdf::wic::frames(path, all_pages, &mut |bgra, w, h, i, n| {
        let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
        for row in bgra.chunks_exact(w as usize * 4) {
            pdf::flatten_row(row, &mut rgb);
        }
        drop(bgra);
        let page = bitmap(rgb, w, h, (96.0, 96.0))?;
        each(&page.img, i, n)
    })
    .map_err(|e| if e.contains(&path.display().to_string()) { e } else { format!("{e}: {}", path.display()) })
}

// ---- encoding ----------------------------------------------------------------

/// The CLSID of GDI+'s encoder for `mime` ("image/tiff", "image/jpeg").
fn encoder(mime: &str) -> Result<GUID, String> {
    pdf::gdiplus();
    unsafe {
        let (mut n, mut bytes) = (0u32, 0u32);
        if GdipGetImageEncodersSize(&mut n, &mut bytes) != GP_OK || n == 0 {
            return Err("이미지 인코더 목록을 읽을 수 없어요".into());
        }
        let mut buf = vec![0u64; (bytes as usize).div_ceil(8)];
        let codecs = buf.as_mut_ptr() as *mut ImageCodecInfo;
        if GdipGetImageEncoders(n, bytes, codecs) != GP_OK {
            return Err("이미지 인코더 목록을 읽을 수 없어요".into());
        }
        for i in 0..n as usize {
            let c = &*codecs.add(i);
            let mut len = 0;
            while *c.MimeType.add(len) != 0 {
                len += 1;
            }
            if String::from_utf16_lossy(std::slice::from_raw_parts(c.MimeType, len)).eq_ignore_ascii_case(mime) {
                return Ok(c.Clsid);
            }
        }
    }
    Err(format!("{mime} 인코더가 없어요"))
}

/// EncoderParameters with room for two; GDI+ reads `Count` of them.
#[repr(C)]
struct Params {
    count: u32,
    p: [EncoderParameter; 2],
}

impl Params {
    /// Long-valued parameters; the values live in `values`, which must stay
    /// put while the parameters are used.
    fn new(values: &mut [(GUID, u32)]) -> Params {
        let blank = || EncoderParameter { Guid: GUID::from_u128(0), NumberOfValues: 0, Type: 0, Value: null_mut() };
        let mut p = Params { count: values.len() as u32, p: [blank(), blank()] };
        for (slot, (guid, value)) in p.p.iter_mut().zip(values.iter_mut()) {
            *slot = EncoderParameter {
                Guid: *guid,
                NumberOfValues: 1,
                Type: EncoderParameterValueTypeLong as u32,
                Value: value as *mut u32 as *mut c_void,
            };
        }
        p
    }

    fn ptr(&self) -> *const EncoderParameters {
        self as *const Params as *const EncoderParameters
    }
}

/// CCITT Group 4 for 1-bit pages (what fax and document scanners use), LZW
/// for the rest: both lossless.
fn tiff_compression(img: &Image) -> u32 {
    if pixel_format(img) == PIXEL_FORMAT_1BPP_INDEXED { EncoderValueCompressionCCITT4 as u32 } else { EncoderValueCompressionLZW as u32 }
}

fn tmp_path(out: &Path) -> PathBuf {
    PathBuf::from(format!("{}.tmp", out.display()))
}

/// Write `images` (in the given order) to `out` as one TIFF, a page per
/// image and every page of a multi-page TIFF; the page count. Pages are
/// added as they are read, into `out` + ".tmp" that replaces `out` only when
/// complete, so a failure never leaves a half-written file.
///
/// GDI+'s multi-frame encoder lives on the first page's image until the
/// final flush, so that page is copied out of its file (`GdipCloneBitmapAreaI`
/// keeps its pixel format and palette); every later page is handed over and
/// dropped. Each page gets its own compression: GDI+ takes CCITT4 for a
/// 1-bit page and LZW for a color one in the same file. GDI+ does write the
/// first page's resolution on every page, though, so the others' are put
/// back afterwards (`fix_resolutions`).
pub fn images_to_tiff(images: &[PathBuf], out: &Path) -> Result<usize, String> {
    if images.is_empty() {
        return Err("이미지가 없어요".into());
    }
    let tmp = tmp_path(out);
    let io = |e: std::io::Error| format!("{}: {e}", out.display());
    let result = (|| {
        let clsid = encoder("image/tiff")?;
        let name = pdf::wide(&tmp);
        let mut first: Option<Image> = None;
        let mut count = 0;
        let mut dpi = Vec::new();
        for p in images {
            each_page(p, &mut |page, _, _| {
                dpi.push(resolution(page).unwrap_or((96.0, 96.0)));
                let mut values = [(EncoderSaveFlag, 0), (EncoderCompression, tiff_compression(page))];
                match &first {
                    None => {
                        values[0].1 = EncoderValueMultiFrame as u32;
                        let copy = clone_page(page)?;
                        let st = unsafe { GdipSaveImageToFile(copy.0, name.as_ptr(), &clsid, Params::new(&mut values).ptr()) };
                        if st != GP_OK {
                            return Err(format!("TIFF를 쓸 수 없어요 (GDI+ 오류 {st})"));
                        }
                        first = Some(copy);
                    }
                    Some(f) => {
                        values[0].1 = EncoderValueFrameDimensionPage as u32;
                        let st = unsafe { GdipSaveAddImage(f.0, page.0, Params::new(&mut values).ptr()) };
                        if st != GP_OK {
                            return Err(format!("{}쪽을 TIFF에 넣을 수 없어요 (GDI+ 오류 {st})", count + 1));
                        }
                    }
                }
                count += 1;
                Ok(())
            })?;
        }
        let first = first.ok_or("이미지가 없어요")?;
        let mut values = [(EncoderSaveFlag, EncoderValueFlush as u32)];
        let st = unsafe { GdipSaveAdd(first.0, Params::new(&mut values[..]).ptr()) };
        drop(first); // closes the file
        if st != GP_OK {
            return Err(format!("TIFF를 마무리할 수 없어요 (GDI+ 오류 {st})"));
        }
        let mut f = std::fs::OpenOptions::new().read(true).write(true).open(&tmp).map_err(io)?;
        if dpi.iter().any(|d| *d != dpi[0]) {
            fix_resolutions(&mut f, &dpi).map_err(io)?;
        }
        f.sync_all().map_err(io)?;
        drop(f);
        std::fs::rename(&tmp, out).map_err(io)?;
        Ok(count)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Set the XResolution / YResolution of the TIFF in `f`, page by page, to
/// `dpi` (and the unit to inches). Pages whose values are missing or shared
/// with an earlier page are left as they are, and so is anything that does
/// not parse (short file, offsets past the end, an IFD chain that loops,
/// BigTIFF): only I/O errors are errors.
fn fix_resolutions<F: std::io::Read + std::io::Write + std::io::Seek>(f: &mut F, dpi: &[(f32, f32)]) -> std::io::Result<()> {
    use std::io::SeekFrom;
    let len = f.seek(SeekFrom::End(0))?;
    if len < 8 {
        return Ok(());
    }
    f.seek(SeekFrom::Start(0))?;
    let mut head = [0u8; 8];
    f.read_exact(&mut head)?;
    let le = match &head[..4] {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return Ok(()),
    };
    let u16_of = |b: &[u8]| if le { u16::from_le_bytes([b[0], b[1]]) } else { u16::from_be_bytes([b[0], b[1]]) };
    let u32_of = |b: &[u8]| if le { u32::from_le_bytes([b[0], b[1], b[2], b[3]]) } else { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) };
    let bytes32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    let bytes16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    // a rational as whole DPI when it is one, else to a hundredth
    let rational = |v: f32| -> [u8; 8] {
        let (n, d) = if (v - v.round()).abs() < 0.005 { (v.round() as u32, 1) } else { ((v * 100.0).round() as u32, 100) };
        let mut r = [0u8; 8];
        r[..4].copy_from_slice(&bytes32(n));
        r[4..].copy_from_slice(&bytes32(d));
        r
    };
    let mut ifd = u32_of(&head[4..]) as u64;
    let mut used = std::collections::HashSet::new();
    let mut seen = std::collections::HashSet::new();
    for &(x, y) in dpi {
        if ifd == 0 || ifd + 2 > len || !seen.insert(ifd) {
            break;
        }
        f.seek(SeekFrom::Start(ifd))?;
        let mut n = [0u8; 2];
        f.read_exact(&mut n)?;
        let n = u16_of(&n) as u64;
        if ifd + 2 + n * 12 + 4 > len {
            break;
        }
        let mut entries = vec![0u8; n as usize * 12 + 4];
        f.read_exact(&mut entries)?;
        let mut writes: Vec<(u64, Vec<u8>)> = Vec::new();
        let mut unit = None;
        for (k, e) in entries.chunks_exact(12).enumerate() {
            let (tag, kind, count) = (u16_of(&e[0..]), u16_of(&e[2..]), u32_of(&e[4..]));
            match (tag, kind, count) {
                // XResolution, YResolution: one RATIONAL, stored elsewhere
                (282 | 283, 5, 1) => {
                    let at = u32_of(&e[8..]) as u64;
                    if at + 8 <= len && used.insert(at) {
                        writes.push((at, rational(if tag == 282 { x } else { y }).to_vec()));
                    }
                }
                // ResolutionUnit: one SHORT, in the entry
                (296, 3, 1) => unit = Some(ifd + 2 + k as u64 * 12 + 8),
                _ => {}
            }
        }
        if let (Some(at), false) = (unit, writes.is_empty()) {
            writes.push((at, bytes16(2).to_vec())); // only with values of our own
        }
        for (at, b) in writes {
            f.seek(SeekFrom::Start(at))?;
            f.write_all(&b)?;
        }
        ifd = u32_of(&entries[n as usize * 12..]) as u64;
    }
    f.flush()
}

/// The active frame of `page` as a bitmap of its own, same pixel format
/// (palette included) and resolution, not tied to the file it came from.
fn clone_page(page: &Image) -> Result<Image, String> {
    let (w, h) = size(page);
    let mut copy: *mut GpBitmap = null_mut();
    let st = unsafe { GdipCloneBitmapAreaI(0, 0, w as i32, h as i32, pixel_format(page), page.0 as *mut GpBitmap, &mut copy) };
    if st != GP_OK || copy.is_null() {
        return Err(format!("첫 쪽을 준비할 수 없어요 (GDI+ 오류 {st})"));
    }
    if let Some((x, y)) = resolution(page) {
        unsafe { GdipBitmapSetResolution(copy, x, y) };
    }
    Ok(Image(copy as *mut GpImage))
}

/// What `images_to_jpgs` did.
#[derive(Debug, Default)]
pub struct JpgReport {
    /// The JPG files written, in order.
    pub made: Vec<PathBuf>,
    /// Inputs left out because they already are JPEGs (by their bytes).
    pub already_jpeg: Vec<PathBuf>,
}

/// `dir`\`name`.jpg for `n` < 2, else `name` (`n`).jpg.
fn jpg_name(dir: &Path, name: &str, n: u32) -> PathBuf {
    if n < 2 { dir.join(format!("{name}.jpg")) } else { dir.join(format!("{name} ({n}).jpg")) }
}

/// The first `n` from `from` whose `jpg_name` is free (a ".tmp" beside it
/// counts as taken).
fn free_number(dir: &Path, name: &str, from: u32) -> u32 {
    let mut n = from;
    while jpg_name(dir, name, n).exists() || tmp_path(&jpg_name(dir, name, n)).exists() {
        n = n.max(1) + 1;
    }
    n
}

/// Move `from` to `to` unless `to` exists; Ok(false) if it does. Unlike
/// `std::fs::rename`, never replaces a file.
fn move_new(from: &Path, to: &Path) -> std::io::Result<bool> {
    if unsafe { MoveFileExW(pdf::wide(from).as_ptr(), pdf::wide(to).as_ptr(), MOVEFILE_WRITE_THROUGH) } != 0 {
        return Ok(true);
    }
    match unsafe { GetLastError() } {
        ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS => Ok(false),
        e => Err(std::io::Error::from_raw_os_error(e as i32)),
    }
}

/// Save `img` as a JPEG named `name` in `dir` (or `name` (2) and so on if
/// that is taken), through a ".tmp" file that is moved to the first free
/// name, so a file that shows up meanwhile is not replaced either; the path
/// written. A page the
/// encoder turns down as it is (an odd pixel format) is saved from 24-bit
/// pixels instead.
fn save_jpeg(img: &Image, dir: &Path, name: &str, clsid: &GUID) -> Result<PathBuf, String> {
    let mut n = free_number(dir, name, 1);
    let tmp = tmp_path(&jpg_name(dir, name, n));
    let wide_tmp = pdf::wide(&tmp);
    let save = |img: &Image| {
        let mut values = [(EncoderQuality, JPEG_QUALITY)];
        unsafe { GdipSaveImageToFile(img.0, wide_tmp.as_ptr(), clsid, Params::new(&mut values).ptr()) }
    };
    let mut st = save(img);
    if st != GP_OK {
        let _ = std::fs::remove_file(&tmp);
        st = save(&rgb_bitmap(img, 1)?.img);
    }
    if st != GP_OK {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("JPG를 쓸 수 없어요 (GDI+ 오류 {st}): {}", jpg_name(dir, name, n).display()));
    }
    loop {
        let out = jpg_name(dir, name, n);
        match move_new(&tmp, &out) {
            Ok(true) => return Ok(out),
            Ok(false) => n = free_number(dir, name, n.max(1) + 1), // taken since: the next one
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("{}: {e}", out.display()));
            }
        }
    }
}

/// Save every page of `images` as a JPG in `dir`: `stem`.jpg, or
/// `stem`_001.jpg, _002... for a multi-page TIFF, never over an existing
/// file. Inputs that already are JPEGs are left out. On a failure the JPGs
/// made so far stay, and the message says how many.
pub fn images_to_jpgs(images: &[PathBuf], dir: &Path) -> Result<JpgReport, String> {
    let mut report = JpgReport::default();
    let clsid = encoder("image/jpeg")?;
    for p in images {
        if matches!(pdf::sniff_file(p), Ok(Some(Kind::Jpeg))) {
            report.already_jpeg.push(p.clone());
            continue;
        }
        let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "image".into());
        let made = &mut report.made;
        let r = each_page(p, &mut |page, i, n| {
            let name = if n > 1 { format!("{stem}_{:03}", i + 1) } else { stem.clone() };
            made.push(save_jpeg(page, dir, &name, &clsid)?);
            Ok(())
        });
        if let Err(e) = r {
            let kept = if report.made.is_empty() { String::new() } else { format!("\n(먼저 만든 JPG {}개는 남겨 뒀어요)", report.made.len()) };
            return Err(format!("{e}{kept}"));
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Graphics::GdiPlus::{GdipGetPropertyItem, GdipGetPropertyItemSize, PropertyItem};

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join(name)
    }

    /// A fresh, empty folder for one test.
    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bashtab-convert-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[derive(Debug, PartialEq)]
    struct PageInfo {
        size: (u32, u32),
        dpi: (u32, u32),
        format: i32,
        compression: u16, // TIFF tag 259: 1 none, 4 CCITT4, 5 LZW; 0 if absent
    }

    const PROPERTY_TAG_COMPRESSION: u32 = 0x0103;

    /// Every page of the image at `path`, as GDI+ reads it back.
    fn pages(path: &Path) -> Vec<PageInfo> {
        let img = pdf::open(path).unwrap();
        let (dim, frames) = pdf::page_frames(&img);
        (0..frames)
            .map(|f| {
                pdf::select_page(&img, &dim, f).unwrap();
                let (x, y) = resolution(&img).unwrap();
                let compression = unsafe {
                    let mut size = 0u32;
                    if GdipGetPropertyItemSize(img.0, PROPERTY_TAG_COMPRESSION, &mut size) != GP_OK || size == 0 {
                        0
                    } else {
                        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
                        let item = buf.as_mut_ptr() as *mut PropertyItem;
                        assert_eq!(GdipGetPropertyItem(img.0, PROPERTY_TAG_COMPRESSION, size, item), GP_OK);
                        *((*item).value as *const u16)
                    }
                };
                PageInfo { size: size(&img), dpi: (x.round() as u32, y.round() as u32), format: pixel_format(&img), compression }
            })
            .collect()
    }

    /// RGB of the top-left pixel of the image's first page.
    fn first_pixel(path: &Path) -> [u8; 3] {
        let img = pdf::open(path).unwrap();
        let (rgb, ..) = pdf::frame_rgb(&img).unwrap();
        [rgb[0], rgb[1], rgb[2]]
    }

    const CCITT4: u16 = 4;
    const LZW: u16 = 5;

    #[test]
    fn merges_single_page_tiffs_into_one() {
        let dir = scratch("merge");
        let out = dir.join("merged.tif");
        let inputs = ["page-a.tif", "page-b.tif", "two-pages.tif"].map(fixture);
        assert_eq!(images_to_tiff(&inputs, &out), Ok(4));
        let p = pages(&out);
        let sizes: Vec<_> = p.iter().map(|p| p.size).collect();
        assert_eq!(sizes, [(30, 20), (20, 30), (16, 24), (24, 16)], "each page once, in order");
        let dpis: Vec<_> = p.iter().map(|p| p.dpi).collect();
        assert_eq!(dpis, [(150, 150), (300, 300), (96, 96), (96, 96)], "resolution kept");
        assert_eq!(p[1].format, PIXEL_FORMAT_8BPP_INDEXED, "grayscale stays 8-bit");
        assert!(p.iter().all(|p| p.compression == LZW), "{p:?}");
        assert!(!tmp_path(&out).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keeps_one_bit_pages_one_bit_with_ccitt4() {
        let dir = scratch("bilevel");
        let out = dir.join("fax.tif");
        assert_eq!(images_to_tiff(&[fixture("bilevel.tif")], &out), Ok(1));
        let p = pages(&out);
        assert_eq!(p, [PageInfo { size: (64, 48), dpi: (200, 200), format: PIXEL_FORMAT_1BPP_INDEXED, compression: CCITT4 }]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mixes_one_bit_and_color_pages_in_one_tiff() {
        let dir = scratch("mixed");
        // color first, then 1-bit, then color again: compression is per page
        let out = dir.join("mixed.tif");
        let inputs = ["page-a.tif", "bilevel.tif", "photo.jpg"].map(fixture);
        assert_eq!(images_to_tiff(&inputs, &out), Ok(3));
        let p = pages(&out);
        let got: Vec<_> = p.iter().map(|p| (p.format, p.compression)).collect();
        assert_eq!(got, [(PIXEL_FORMAT_24BPP_RGB, LZW), (PIXEL_FORMAT_1BPP_INDEXED, CCITT4), (PIXEL_FORMAT_24BPP_RGB, LZW)]);
        // and 1-bit first, the page the encoder hangs on
        let out = dir.join("mixed2.tif");
        let inputs = ["bilevel.tif", "page-a.tif"].map(fixture);
        assert_eq!(images_to_tiff(&inputs, &out), Ok(2));
        let got: Vec<_> = pages(&out).iter().map(|p| (p.format, p.compression, p.size, p.dpi)).collect();
        assert_eq!(
            got,
            [(PIXEL_FORMAT_1BPP_INDEXED, CCITT4, (64, 48), (200, 200)), (PIXEL_FORMAT_24BPP_RGB, LZW, (30, 20), (150, 150))],
            "each page keeps its own resolution, not the first page's"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn jpg_to_tiff_and_back_turns_rotated_photos_upright() {
        let dir = scratch("roundtrip");
        // rotated.jpg is stored 40x20 with orientation 6 (rotate 90 clockwise)
        let tif = dir.join("photos.tif");
        assert_eq!(images_to_tiff(&["photo.jpg", "rotated.jpg"].map(fixture), &tif), Ok(2));
        let sizes: Vec<_> = pages(&tif).iter().map(|p| p.size).collect();
        assert_eq!(sizes, [(30, 20), (20, 40)]);
        let r = images_to_jpgs(&[tif], &dir).unwrap();
        assert_eq!(r.made, [dir.join("photos_001.jpg"), dir.join("photos_002.jpg")]);
        let sizes: Vec<_> = r.made.iter().map(|j| pages(j)[0].size).collect();
        assert_eq!(sizes, [(30, 20), (20, 40)], "upright once, not turned again");
        for j in &r.made {
            assert_eq!(pdf::sniff_file(j).unwrap(), Some(Kind::Jpeg));
            assert_eq!(pdf::orientation(&pdf::open(j).unwrap()), 1);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn numbers_the_pages_of_a_multi_page_tiff() {
        let dir = scratch("numbered");
        let r = images_to_jpgs(&[fixture("two-pages.tif"), fixture("rotated-pages.tif"), fixture("page-a.tif")], &dir).unwrap();
        let names: Vec<_> = r.made.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["two-pages_001.jpg", "two-pages_002.jpg", "rotated-pages_001.jpg", "rotated-pages_002.jpg", "page-a.jpg"]);
        let sizes: Vec<_> = r.made.iter().map(|j| pages(j)[0].size).collect();
        assert_eq!(sizes[2..4], [(24, 16), (16, 24)], "each page turned once");
        assert_eq!(pages(&r.made[4])[0].dpi, (150, 150), "resolution kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn never_overwrites_an_existing_jpg() {
        let dir = scratch("collide");
        std::fs::write(dir.join("page-a.jpg"), b"mine").unwrap();
        std::fs::write(dir.join("page-a (2).jpg"), b"mine too").unwrap();
        let r = images_to_jpgs(&[fixture("page-a.tif"), fixture("page-a.tif")], &dir).unwrap();
        assert_eq!(r.made, [dir.join("page-a (3).jpg"), dir.join("page-a (4).jpg")]);
        assert_eq!(std::fs::read(dir.join("page-a.jpg")).unwrap(), b"mine");
        assert_eq!(jpg_name(&dir, "new", free_number(&dir, "new", 1)), dir.join("new.jpg"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leaves_jpegs_out_of_jpg_conversion() {
        let dir = scratch("skipjpeg");
        // no-extension is a JPEG without the name to say so
        let inputs = [fixture("photo.jpg"), fixture("no-extension"), fixture("misnamed.jpg")];
        let r = images_to_jpgs(&inputs, &dir).unwrap();
        assert_eq!(r.already_jpeg, inputs[..2]);
        assert_eq!(r.made, [dir.join("misnamed.jpg")], "the PNG named .jpg is converted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn puts_transparent_images_on_white() {
        let dir = scratch("alpha");
        // alpha.png is fully transparent
        let r = images_to_jpgs(&[fixture("alpha.png")], &dir).unwrap();
        assert!(first_pixel(&r.made[0]).iter().all(|&c| c >= 250), "{:?}", first_pixel(&r.made[0]));
        let tif = dir.join("alpha.tif");
        assert_eq!(images_to_tiff(&[fixture("alpha.png")], &tif), Ok(1));
        assert_eq!(first_pixel(&tif), [255, 255, 255]);
        assert_eq!(pages(&tif)[0].format, PIXEL_FORMAT_24BPP_RGB, "no alpha channel left");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn turns_one_bit_pages_into_valid_jpgs() {
        let dir = scratch("bilevel-jpg");
        let r = images_to_jpgs(&[fixture("bilevel.tif")], &dir).unwrap();
        let p = pages(&r.made[0]);
        assert_eq!((p[0].size, p[0].dpi), ((64, 48), (200, 200)));
        assert_eq!(first_pixel(&r.made[0]), [255, 255, 255]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn starts_with_a_multi_page_tiff() {
        // the first page is copied for the encoder, the second comes from
        // the same open file after it
        let dir = scratch("first-multi");
        let out = dir.join("out.tif");
        assert_eq!(images_to_tiff(&[fixture("gray-pages.tif"), fixture("page-a.tif")], &out), Ok(3));
        let got: Vec<_> = pages(&out).iter().map(|p| (p.size, p.format, p.dpi)).collect();
        assert_eq!(
            got,
            [((20, 10), PIXEL_FORMAT_8BPP_INDEXED, (300, 300)), ((10, 20), PIXEL_FORMAT_8BPP_INDEXED, (300, 300)), ((30, 20), PIXEL_FORMAT_24BPP_RGB, (150, 150))]
        );
        let first = |f: u32| {
            let img = pdf::open(&out).unwrap();
            let (dim, _) = pdf::page_frames(&img);
            pdf::select_page(&img, &dim, f).unwrap();
            pdf::frame_rgb(&img).unwrap().0[0]
        };
        assert_eq!((first(0), first(1)), (60, 200), "page 2 is the source's page 2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn turns_each_page_by_its_own_orientation() {
        // turned-first-page.tif: page 1 stored 24x12 with orientation 6, page 2 16x10 upright
        let dir = scratch("per-page-turn");
        let out = dir.join("out.tif");
        assert_eq!(images_to_tiff(&[fixture("turned-first-page.tif")], &out), Ok(2));
        let sizes: Vec<_> = pages(&out).iter().map(|p| p.size).collect();
        assert_eq!(sizes, [(12, 24), (16, 10)]);
        let r = images_to_jpgs(&[fixture("turned-first-page.tif")], &dir).unwrap();
        let sizes: Vec<_> = r.made.iter().map(|j| pages(j)[0].size).collect();
        assert_eq!(sizes, [(12, 24), (16, 10)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_every_page_of_a_tiff_through_wic() {
        // the path for TIFFs GDI+ cannot open; GDI+ reads this one, so call it directly
        let mut got = Vec::new();
        page_with_wic(&fixture("two-pages.tif"), true, &mut |img, i, n| {
            got.push((size(img), i, n));
            Ok(())
        })
        .unwrap();
        assert_eq!(got, [((16, 24), 0, 2), ((24, 16), 1, 2)]);
        let mut first = 0;
        page_with_wic(&fixture("two-pages.tif"), false, &mut |_, _, n| {
            first += n;
            Ok(())
        })
        .unwrap();
        assert_eq!(first, 1, "other kinds: the first frame only");
    }

    #[test]
    fn converts_wic_images() {
        let dir = scratch("wic");
        let inputs = ["image.webp", "image.avif"].map(fixture);
        let out = dir.join("out.tif");
        assert_eq!(images_to_tiff(&inputs, &out), Ok(2));
        let sizes: Vec<_> = pages(&out).iter().map(|p| p.size).collect();
        assert_eq!(sizes, [(30, 20), (20, 30)]);
        assert_eq!(first_pixel(&out), [255, 255, 255], "WebP transparency on white");
        let r = images_to_jpgs(&inputs, &dir).unwrap();
        assert_eq!(r.made, [dir.join("image.jpg"), dir.join("image (2).jpg")], "same stem: numbered");
        let sizes: Vec<_> = r.made.iter().map(|j| pages(j)[0].size).collect();
        assert_eq!(sizes, [(30, 20), (20, 30)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn flattens_palette_transparency_onto_white() {
        // palette-alpha.gif: left half the transparent index (red underneath), right half blue
        let src = pdf::open(&fixture("palette-alpha.gif")).unwrap();
        assert_eq!(pixel_format(&src), PIXEL_FORMAT_8BPP_INDEXED);
        assert!(has_alpha(&src), "a transparent palette entry counts");
        assert!(!has_alpha(&pdf::open(&fixture("gray-pages.tif")).unwrap()));
        let dir = scratch("palette-alpha");
        let out = dir.join("out.tif");
        assert_eq!(images_to_tiff(&[fixture("palette-alpha.gif")], &out), Ok(1));
        let (rgb, ..) = pdf::frame_rgb(&pdf::open(&out).unwrap()).unwrap();
        assert_eq!((&rgb[..3], &rgb[11 * 3..12 * 3]), (&[255, 255, 255][..], &[0, 0, 200][..]));
        let r = images_to_jpgs(&[fixture("palette-alpha.gif")], &dir).unwrap();
        assert!(first_pixel(&r.made[0]).iter().all(|&c| c >= 245), "{:?}", first_pixel(&r.made[0]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn moves_into_place_without_replacing() {
        let dir = scratch("move-new");
        let (from, to) = (dir.join("a.tmp"), dir.join("a.jpg"));
        std::fs::write(&from, b"new").unwrap();
        std::fs::write(&to, b"someone else's").unwrap();
        assert!(!move_new(&from, &to).unwrap(), "taken: not moved");
        assert_eq!(std::fs::read(&to).unwrap(), b"someone else's");
        assert!(from.exists());
        std::fs::remove_file(&to).unwrap();
        assert!(move_new(&from, &to).unwrap());
        assert_eq!(std::fs::read(&to).unwrap(), b"new");
        assert_eq!(free_number(&dir, "a", 1), 2);
        assert_eq!(jpg_name(&dir, "a", 2), dir.join("a (2).jpg"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A TIFF skeleton: `ifds` IFDs, each XResolution and YResolution 72/1
    /// and ResolutionUnit 3 (cm), chained; the last points at `last_next`.
    /// IFD k sits at 8 + 58k, its rationals right after its 42 bytes.
    fn skeleton(le: bool, ifds: u32, last_next: u32) -> Vec<u8> {
        let b16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let b32 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut t = if le { b"II*\0".to_vec() } else { b"MM\0*".to_vec() };
        t.extend(b32(8));
        for k in 0..ifds {
            let at = 8 + 58 * k;
            t.extend(b16(3));
            for (tag, kind, value) in [(282u16, 5u16, at + 42), (283, 5, at + 50)] {
                t.extend(b16(tag));
                t.extend(b16(kind));
                t.extend(b32(1));
                t.extend(b32(value));
            }
            t.extend(b16(296));
            t.extend(b16(3));
            t.extend(b32(1));
            t.extend(b16(3));
            t.extend([0, 0]);
            t.extend(b32(if k + 1 == ifds { last_next } else { at + 58 }));
            for v in [72, 1, 72, 1] {
                t.extend(b32(v));
            }
        }
        t
    }

    /// (x num, x den, y num, y den, unit) of each IFD of a `skeleton`.
    fn resolutions(t: &[u8], le: bool, ifds: u32) -> Vec<(u32, u32, u32, u32, u16)> {
        let u32_at = |i: usize| {
            let b = [t[i], t[i + 1], t[i + 2], t[i + 3]];
            if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) }
        };
        let u16_at = |i: usize| if le { u16::from_le_bytes([t[i], t[i + 1]]) } else { u16::from_be_bytes([t[i], t[i + 1]]) };
        (0..ifds as usize).map(|k| 8 + 58 * k).map(|a| (u32_at(a + 42), u32_at(a + 46), u32_at(a + 50), u32_at(a + 54), u16_at(a + 2 + 24 + 8))).collect()
    }

    fn patched(t: Vec<u8>, dpi: &[(f32, f32)]) -> Vec<u8> {
        let mut c = std::io::Cursor::new(t);
        fix_resolutions(&mut c, dpi).expect("only I/O errors are errors");
        c.into_inner()
    }

    #[test]
    fn puts_each_page_resolution_back() {
        for le in [true, false] {
            let t = patched(skeleton(le, 2, 0), &[(200.0, 200.0), (150.0, 72.5)]);
            assert_eq!(resolutions(&t, le, 2), [(200, 1, 200, 1, 2), (150, 1, 7250, 100, 2)], "little-endian: {le}");
        }
        // an IFD chain that points back at itself: patched once, then stop
        let t = patched(skeleton(true, 1, 8), &[(200.0, 200.0), (300.0, 300.0)]);
        assert_eq!(resolutions(&t, true, 1), [(200, 1, 200, 1, 2)]);
        // fewer pages than IFDs: the rest are left alone
        let t = patched(skeleton(true, 2, 0), &[(300.0, 300.0)]);
        assert_eq!(resolutions(&t, true, 2), [(300, 1, 300, 1, 2), (72, 1, 72, 1, 3)]);
    }

    #[test]
    fn leaves_what_it_cannot_parse_alone() {
        let dpi = [(200.0, 200.0)];
        let mut far = skeleton(true, 1, 0);
        far[4..8].copy_from_slice(&5000u32.to_le_bytes()); // IFD past the end
        let mut many = skeleton(true, 1, 0);
        many[8..10].copy_from_slice(&500u16.to_le_bytes()); // more entries than the file holds
        let mut big = skeleton(true, 1, 0);
        big[..4].copy_from_slice(b"II+\0"); // BigTIFF
        let mut off_end = skeleton(true, 1, 0);
        off_end[18..22].copy_from_slice(&4000u32.to_le_bytes()); // XResolution value past the end
        for t in [b"II*".to_vec(), b"II*\0\x08\0".to_vec(), far, many, big] {
            assert_eq!(patched(t.clone(), &dpi), t);
        }
        let t = patched(off_end, &dpi);
        assert_eq!(resolutions(&t, true, 1), [(72, 1, 200, 1, 2)], "only the value that is there");
    }

    #[test]
    fn keeps_the_old_tiff_on_failure() {
        let dir = scratch("keep");
        let out = dir.join("out.tif");
        std::fs::write(&out, b"previous").unwrap();
        let bad = dir.join("broken.png");
        std::fs::write(&bad, b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").unwrap();
        // fails after the first page is written, and on the very first
        for inputs in [vec![fixture("photo.jpg"), bad.clone()], vec![bad.clone()], vec![fixture("not-an-image.png")]] {
            assert!(images_to_tiff(&inputs, &out).is_err());
            assert_eq!(std::fs::read(&out).unwrap(), b"previous", "old file untouched");
            assert!(!tmp_path(&out).exists(), "temp file cleaned up");
        }
        assert_eq!(images_to_tiff(&[fixture("photo.jpg")], &out), Ok(1));
        assert_eq!(pages(&out).len(), 1);
        // JPG: what was made stays, nothing half-written is left
        let err = images_to_jpgs(&[fixture("page-a.tif"), bad], &dir).unwrap_err();
        assert!(err.contains("1개는 남겨 뒀어요"), "{err}");
        assert!(dir.join("page-a.jpg").exists());
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(!left.iter().any(|n| n.ends_with(".tmp")), "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
