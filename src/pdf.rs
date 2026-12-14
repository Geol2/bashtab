//! Images (JPEG, PNG, TIFF, BMP, GIF) to one PDF, one image per A4 page.
//!
//! JPEGs go in as they are (DCTDecode), so they keep their quality and size.
//! Everything else is decoded with GDI+ (built into Windows), flattened onto
//! white and stored losslessly (FlateDecode). Multi-page TIFFs give one page
//! per frame; camera JPEGs are turned upright from their EXIF orientation.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::Once;

use windows_sys::Win32::Graphics::GdiPlus::{
    BitmapData, FrameDimensionPage, GdipBitmapLockBits, GdipBitmapUnlockBits, GdipCreateBitmapFromFile, GdipDisposeImage,
    GdipGetImageHeight, GdipGetImageWidth, GdipGetPropertyItem, GdipGetPropertyItemSize, GdipImageGetFrameCount,
    GdipImageGetFrameDimensionsCount, GdipImageGetFrameDimensionsList, GdipImageSelectActiveFrame,
    GdiplusStartup, GdiplusStartupInput, GpBitmap, GpImage, ImageLockModeRead, PropertyItem, PropertyTagOrientation, Rect,
    Status,
};

/// Extensions offered in the file picker and accepted when dropped.
pub const IMAGE_EXTS: [&str; 7] = ["jpg", "jpeg", "png", "tif", "tiff", "bmp", "gif"];

pub fn is_image(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

// ---- PDF writing (no Windows calls; unit-tested) ---------------------------

pub enum ImageData {
    /// A baseline or progressive JPEG file, embedded unchanged.
    Jpeg { bytes: Vec<u8>, components: u8 },
    /// 8-bit RGB samples, zlib-compressed.
    Flate { zlib: Vec<u8> },
}

pub struct Page {
    pub width: u32, // pixels
    pub height: u32,
    pub data: ImageData,
}

const A4_W: f64 = 595.28; // points
const A4_H: f64 = 841.89;

/// A4 in the image's orientation, and where the image sits on it: scaled to
/// fit, centered. Returns (page w, page h, x, y, w, h) in points.
pub fn place(width: u32, height: u32) -> (f64, f64, f64, f64, f64, f64) {
    let (pw, ph) = if width > height { (A4_H, A4_W) } else { (A4_W, A4_H) };
    let s = (pw / width.max(1) as f64).min(ph / height.max(1) as f64);
    let (w, h) = (width as f64 * s, height as f64 * s);
    (pw, ph, (pw - w) / 2.0, (ph - h) / 2.0, w, h)
}

/// Writes a PDF one page at a time, so only the current image is in memory.
/// Object 1 is the catalog and 2 the page tree, written last once every page
/// is known; each page adds a page, content and image object.
pub struct PdfWriter<W: std::io::Write> {
    out: W,
    pos: usize,
    offsets: Vec<usize>, // by object id - 1
    pages: Vec<usize>,   // page object ids
}

impl<W: std::io::Write> PdfWriter<W> {
    pub fn new(mut out: W) -> std::io::Result<Self> {
        let head = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n";
        out.write_all(head)?;
        let mut w = PdfWriter { out, pos: head.len(), offsets: vec![0, 0], pages: Vec::new() };
        w.obj(1, &[b"<< /Type /Catalog /Pages 2 0 R >>"])?;
        Ok(w)
    }

    fn put(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.pos += b.len();
        self.out.write_all(b)
    }

    fn obj(&mut self, id: usize, parts: &[&[u8]]) -> std::io::Result<()> {
        if self.offsets.len() < id {
            self.offsets.resize(id, 0);
        }
        self.offsets[id - 1] = self.pos;
        self.put(format!("{id} 0 obj\n").as_bytes())?;
        for part in parts {
            self.put(part)?;
        }
        self.put(b"\nendobj\n")
    }

    fn stream(&mut self, id: usize, dict: &str, data: &[u8]) -> std::io::Result<()> {
        let head = format!("<< {dict} /Length {} >>\nstream\n", data.len());
        self.obj(id, &[head.as_bytes(), data, b"\nendstream"])
    }

    pub fn page(&mut self, p: &Page) -> std::io::Result<()> {
        let pid = self.offsets.len() + 1;
        let (cid, iid) = (pid + 1, pid + 2);
        let (pw, ph, x, y, w, h) = place(p.width, p.height);
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw:.2} {ph:.2}] \
             /Resources << /XObject << /Im0 {iid} 0 R >> >> /Contents {cid} 0 R >>"
        );
        self.obj(pid, &[page.as_bytes()])?;
        let content = format!("q {w:.2} 0 0 {h:.2} {x:.2} {y:.2} cm /Im0 Do Q");
        self.stream(cid, "", content.as_bytes())?;
        let head = format!("/Type /XObject /Subtype /Image /Width {} /Height {} /BitsPerComponent 8", p.width, p.height);
        match &p.data {
            ImageData::Jpeg { bytes, components } => {
                let cs = if *components == 1 { "/DeviceGray" } else { "/DeviceRGB" };
                self.stream(iid, &format!("{head} /ColorSpace {cs} /Filter /DCTDecode"), bytes)?
            }
            ImageData::Flate { zlib } => self.stream(iid, &format!("{head} /ColorSpace /DeviceRGB /Filter /FlateDecode"), zlib)?,
        }
        self.pages.push(pid);
        Ok(())
    }

    /// Page tree, xref and trailer; returns the writer.
    pub fn finish(mut self) -> std::io::Result<W> {
        let kids: Vec<String> = self.pages.iter().map(|id| format!("{id} 0 R")).collect();
        let tree = format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), self.pages.len());
        self.obj(2, &[tree.as_bytes()])?;
        let xref = self.pos;
        let n = self.offsets.len() + 1;
        let mut tail = format!("xref\n0 {n}\n0000000000 65535 f \n");
        for off in &self.offsets {
            tail.push_str(&format!("{off:010} 00000 n \n"));
        }
        tail.push_str(&format!("trailer\n<< /Size {n} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"));
        self.put(tail.as_bytes())?;
        self.out.flush()?;
        Ok(self.out)
    }
}

/// The whole PDF file for `pages`, in memory.
#[cfg(test)]
pub fn build_pdf(pages: &[Page]) -> Vec<u8> {
    let mut w = PdfWriter::new(Vec::new()).expect("Vec write");
    for p in pages {
        w.page(p).expect("Vec write");
    }
    w.finish().expect("Vec write")
}

/// Width, height and color components of a JPEG that PDF can embed as is
/// (baseline or progressive Huffman, 1 or 3 components); None otherwise.
pub fn jpeg_info(b: &[u8]) -> Option<(u32, u32, u8)> {
    if b.len() < 4 || b[0] != 0xFF || b[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 4 <= b.len() {
        if b[i] != 0xFF {
            return None;
        }
        let m = b[i + 1];
        if m == 0xFF {
            i += 1; // fill byte
            continue;
        }
        if m == 0xD8 || (0xD0..=0xD7).contains(&m) || m == 0x01 {
            i += 2; // markers without a length
            continue;
        }
        let len = u16::from_be_bytes([b[i + 2], b[i + 3]]) as usize;
        if len < 2 {
            return None;
        }
        match m {
            0xC0..=0xC2 => {
                let s = b.get(i + 4..i + 10)?;
                let (h, w, n) = (u16::from_be_bytes([s[1], s[2]]), u16::from_be_bytes([s[3], s[4]]), s[5]);
                return (s[0] == 8 && w > 0 && h > 0 && (n == 1 || n == 3)).then_some((w as u32, h as u32, n));
            }
            // other SOFs: lossless / arithmetic coding, not for DCTDecode
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return None,
            0xD9 | 0xDA => return None, // end or scan before any frame header
            _ => i += 2 + len,
        }
    }
    None
}

/// File-name order with digit runs compared as numbers: scan2 < scan10.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let num = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        s.push(c);
                        it.next();
                    }
                    s
                };
                let (na, nb) = (num(&mut a), num(&mut b));
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb)).then_with(|| na.len().cmp(&nb.len()));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = x.to_lowercase().cmp(y.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                a.next();
                b.next();
            }
        }
    }
}

/// Sort image paths by file name, naturally.
pub fn sort_paths(paths: &mut [PathBuf]) {
    let name = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    paths.sort_by(|a, b| natural_cmp(&name(a), &name(b)));
}

// ---- decoding with GDI+ ------------------------------------------------------

const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200A;
const GP_OK: Status = 0;
/// Decoding holds about 10 bytes a pixel at once (GDI+'s bitmap, our RGB
/// copy, a turned copy); past this, refuse instead of risking an
/// out-of-memory abort that would take the terminals with it.
const MAX_PIXELS: u64 = 100_000_000;

fn gdiplus() {
    static START: Once = Once::new();
    START.call_once(|| unsafe {
        let input = GdiplusStartupInput { GdiplusVersion: 1, ..std::mem::zeroed() };
        let mut token = 0usize;
        GdiplusStartup(&mut token, &input, null_mut()); // kept for the process
    });
}

struct Image(*mut GpImage);

impl Drop for Image {
    fn drop(&mut self) {
        unsafe { GdipDisposeImage(self.0) };
    }
}

fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn open(path: &Path) -> Result<Image, String> {
    gdiplus();
    let mut bmp: *mut GpBitmap = null_mut();
    let st = unsafe { GdipCreateBitmapFromFile(wide(path).as_ptr(), &mut bmp) };
    if st != GP_OK || bmp.is_null() {
        return Err(format!("이미지를 읽을 수 없어요 (GDI+ 오류 {st}): {}", path.display()));
    }
    Ok(Image(bmp as *mut GpImage))
}

/// EXIF orientation (1 = upright), if the image has one.
fn orientation(img: &Image) -> u16 {
    unsafe {
        let mut size = 0u32;
        if GdipGetPropertyItemSize(img.0, PropertyTagOrientation, &mut size) != GP_OK || size == 0 {
            return 1;
        }
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let item = buf.as_mut_ptr() as *mut PropertyItem;
        if GdipGetPropertyItem(img.0, PropertyTagOrientation, size, item) != GP_OK || (*item).value.is_null() || (*item).length < 2 {
            return 1;
        }
        *((*item).value as *const u16)
    }
}

/// `rgb` (w x h, 3 bytes a pixel) turned upright from EXIF `orientation`;
/// returns the new pixels and size.
pub fn orient(rgb: &[u8], w: u32, h: u32, orientation: u16) -> (Vec<u8>, u32, u32) {
    if !(2..=8).contains(&orientation) {
        return (rgb.to_vec(), w, h);
    }
    let (w, h) = (w as usize, h as usize);
    let swap = orientation >= 5;
    let (ow, oh) = if swap { (h, w) } else { (w, h) };
    let mut out = vec![0u8; rgb.len()];
    for y in 0..oh {
        for x in 0..ow {
            let (sx, sy) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x), // 8
            };
            let (d, s) = ((y * ow + x) * 3, (sy * w + sx) * 3);
            out[d..d + 3].copy_from_slice(&rgb[s..s + 3]);
        }
    }
    (out, ow as u32, oh as u32)
}

/// The active frame's pixels as RGB on white, turned upright from EXIF
/// `orientation`, zlib-compressed.
fn decode_frame(img: &Image, orientation: u16) -> Result<Page, String> {
    unsafe {
        let (mut w, mut h) = (0u32, 0u32);
        GdipGetImageWidth(img.0, &mut w);
        GdipGetImageHeight(img.0, &mut h);
        if w == 0 || h == 0 {
            return Err("크기가 0인 이미지예요".into());
        }
        if w as u64 * h as u64 > MAX_PIXELS {
            return Err(format!("너무 큰 이미지예요 ({w}×{h}, 최대 {}백만 화소)", MAX_PIXELS / 1_000_000));
        }
        let rect = Rect { X: 0, Y: 0, Width: w as i32, Height: h as i32 };
        let mut data: BitmapData = std::mem::zeroed();
        let st = GdipBitmapLockBits(img.0 as *mut GpBitmap, &rect, ImageLockModeRead as u32, PIXEL_FORMAT_32BPP_ARGB, &mut data);
        if st != GP_OK {
            return Err(format!("픽셀을 읽을 수 없어요 (GDI+ 오류 {st})"));
        }
        let mut rgb = Vec::with_capacity(w as usize * h as usize * 3);
        for y in 0..h as isize {
            let row = (data.Scan0 as *const u8).offset(y * data.Stride as isize);
            let row = std::slice::from_raw_parts(row, w as usize * 4);
            for px in row.chunks_exact(4) {
                // BGRA in memory; blend onto white by alpha
                let a = px[3] as u32;
                for c in [px[2], px[1], px[0]] {
                    rgb.push(((c as u32 * a + 255 * (255 - a) + 127) / 255) as u8);
                }
            }
        }
        GdipBitmapUnlockBits(img.0 as *mut GpBitmap, &mut data);
        let (rgb, w, h) = if orientation == 1 { (rgb, w, h) } else { orient(&rgb, w, h, orientation) };
        let zlib = miniz_oxide::deflate::compress_to_vec_zlib(&rgb, 6);
        Ok(Page { width: w, height: h, data: ImageData::Flate { zlib } })
    }
}

/// The pages one image file gives, handed to `each` one at a time: a JPEG
/// unchanged when it can be, else every page of a TIFF (one frame of
/// anything else), decoded.
pub fn load_pages(path: &Path, each: &mut dyn FnMut(Page) -> Result<(), String>) -> Result<(), String> {
    let img = open(path)?;
    let turn = orientation(&img);
    if turn == 1 {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if let Some((width, height, components)) = jpeg_info(&bytes) {
            return each(Page { width, height, data: ImageData::Jpeg { bytes, components } });
        }
    }
    let mut frames = 1;
    let mut dim: windows_sys::core::GUID = unsafe { std::mem::zeroed() };
    unsafe {
        let mut n = 0u32;
        if GdipImageGetFrameDimensionsCount(img.0, &mut n) == GP_OK
            && n > 0
            && GdipImageGetFrameDimensionsList(img.0, &mut dim, 1) == GP_OK
            && guid_eq(&dim, &FrameDimensionPage)
        {
            GdipImageGetFrameCount(img.0, &dim, &mut frames);
        }
    }
    let fail = |e: String| format!("{e}: {}", path.display());
    for f in 0..frames.max(1) {
        if frames > 1 {
            let st = unsafe { GdipImageSelectActiveFrame(img.0, &dim, f) };
            if st != GP_OK {
                return Err(fail(format!("{}쪽을 읽을 수 없어요 (GDI+ 오류 {st})", f + 1)));
            }
        }
        let page = decode_frame(&img, turn);
        each(page.map_err(fail)?)?;
    }
    Ok(())
}

fn guid_eq(a: &windows_sys::core::GUID, b: &windows_sys::core::GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

/// Write `images` (in the given order) to `out` as one PDF; the page count.
/// Pages are written as they are read, into `out` + ".tmp" that replaces
/// `out` only when complete, so a failure never leaves a half-written file.
pub fn images_to_pdf(images: &[PathBuf], out: &Path) -> Result<usize, String> {
    if images.is_empty() {
        return Err("이미지가 없어요".into());
    }
    let tmp = PathBuf::from(format!("{}.tmp", out.display()));
    let io = |e: std::io::Error| format!("{}: {e}", out.display());
    let result = (|| {
        let file = std::fs::File::create(&tmp).map_err(io)?;
        let mut pdf = PdfWriter::new(std::io::BufWriter::new(file)).map_err(io)?;
        let mut count = 0;
        for p in images {
            load_pages(p, &mut |page| {
                count += 1;
                pdf.page(&page).map_err(io)
            })?;
        }
        let file = pdf.finish().map_err(io)?.into_inner().map_err(|e| io(e.into_error()))?;
        file.sync_all().map_err(io)?;
        drop(file);
        std::fs::rename(&tmp, out).map_err(io)?;
        Ok(count)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join(name)
    }

    fn pages_of(name: &str) -> Vec<Page> {
        let mut v = Vec::new();
        load_pages(&fixture(name), &mut |p| {
            v.push(p);
            Ok(())
        })
        .unwrap();
        v
    }

    /// Objects the xref table points at must start there.
    fn check_xref(pdf: &[u8]) {
        // byte offsets, so work on the raw bytes (streams are binary)
        let find = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).rposition(|w| w == needle);
        let sx = find(pdf, b"startxref\n").expect("startxref");
        let tail = std::str::from_utf8(&pdf[sx..]).unwrap();
        let start: usize = tail.lines().nth(1).unwrap().parse().unwrap();
        let table = std::str::from_utf8(&pdf[start..sx]).unwrap();
        assert!(table.starts_with("xref\n"));
        let entries: Vec<&str> = table.lines().skip(3).take_while(|l| l.ends_with(" n ")).collect();
        assert!(!entries.is_empty());
        for (k, e) in entries.iter().enumerate() {
            let off: usize = e[..10].parse().unwrap();
            assert!(pdf[off..].starts_with(format!("{} 0 obj", k + 1).as_bytes()), "object {} at {off}", k + 1);
        }
        assert!(pdf.ends_with(b"%%EOF\n"));
    }

    #[test]
    fn places_on_a4_in_the_image_orientation() {
        let (pw, ph, x, y, w, h) = place(1000, 2000);
        assert_eq!((pw, ph), (A4_W, A4_H));
        assert!((h - A4_H).abs() < 0.01 && w < A4_W && (x - (A4_W - w) / 2.0).abs() < 0.01 && y.abs() < 0.01);
        let (pw, ph, ..) = place(3000, 2000);
        assert_eq!((pw, ph), (A4_H, A4_W));
    }

    #[test]
    fn builds_a_well_formed_pdf() {
        let pages = vec![
            Page { width: 2, height: 1, data: ImageData::Flate { zlib: miniz_oxide::deflate::compress_to_vec_zlib(&[0; 6], 6) } },
            Page { width: 1, height: 1, data: ImageData::Jpeg { bytes: vec![0xFF, 0xD8, 0xFF, 0xD9], components: 1 } },
        ];
        let pdf = build_pdf(&pages);
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.starts_with("%PDF-1.4"));
        assert!(text.contains("/Count 2"));
        assert!(text.contains("/Filter /FlateDecode") && text.contains("/Filter /DCTDecode /Length 4"));
        assert!(text.contains("/ColorSpace /DeviceGray"));
        assert!(text.contains(&format!("/MediaBox [0 0 {A4_H:.2} {A4_W:.2}]")), "wide image -> landscape");
        check_xref(&pdf);
    }

    #[test]
    fn reads_jpeg_frame_headers() {
        // SOI, APP0 (len 4), SOF0: precision 8, height 0x0102, width 0x0304, 3 comps
        let j = [0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xC0, 0, 17, 8, 1, 2, 3, 4, 3];
        assert_eq!(jpeg_info(&j), Some((0x0304, 0x0102, 3)));
        let mut cmyk = j;
        cmyk[17] = 4;
        assert_eq!(jpeg_info(&cmyk), None, "CMYK is decoded instead");
        let mut arith = j;
        arith[9] = 0xC9;
        assert_eq!(jpeg_info(&arith), None, "arithmetic coding is decoded instead");
        let mut twelve = j;
        twelve[12] = 12;
        assert_eq!(jpeg_info(&twelve), None, "12-bit samples are decoded instead");
        assert_eq!(jpeg_info(b"\x89PNG\r\n"), None);
    }

    #[test]
    fn sorts_file_names_naturally() {
        let mut v: Vec<PathBuf> = ["scan10.jpg", "Scan2.jpg", "scan1.png", "a.tif"].iter().map(PathBuf::from).collect();
        sort_paths(&mut v);
        let names: Vec<_> = v.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.tif", "scan1.png", "Scan2.jpg", "scan10.jpg"]);
        assert_eq!(natural_cmp("p007", "p7"), Ordering::Greater);
    }

    #[test]
    fn recognizes_image_files() {
        assert!(is_image(Path::new("C:\\x\\Photo.JPG")));
        assert!(is_image(Path::new("scan.tiff")));
        assert!(!is_image(Path::new("notes.txt")));
        assert!(!is_image(Path::new("folder")));
    }

    #[test]
    fn converts_real_files() {
        let files = ["photo.jpg", "alpha.png", "two-pages.tif", "rotated.jpg"].map(fixture);
        let out = std::env::temp_dir().join(format!("bashtab-pdf-test-{}.pdf", std::process::id()));
        let pages = images_to_pdf(&files, &out).expect("convert");
        assert_eq!(pages, 1 + 1 + 2 + 1);
        let pdf = std::fs::read(&out).unwrap();
        let _ = std::fs::remove_file(&out);
        let text = String::from_utf8_lossy(&pdf);
        assert_eq!(text.matches("/DCTDecode").count(), 1, "upright JPEG embedded as is");
        assert_eq!(text.matches("/FlateDecode").count(), 4, "PNG, 2 TIFF pages and the rotated JPEG decoded");
        check_xref(&pdf);
    }

    #[test]
    fn turns_exif_rotated_photos_upright() {
        // rotated.jpg is stored 40x20 with orientation 6 (rotate 90 clockwise)
        let pages = pages_of("rotated.jpg");
        assert_eq!((pages[0].width, pages[0].height), (20, 40));
    }

    #[test]
    fn flattens_transparency_onto_white() {
        // alpha.png is fully transparent: every pixel must come out white
        let pages = pages_of("alpha.png");
        let ImageData::Flate { zlib } = &pages[0].data else { panic!("PNG should be decoded") };
        let rgb = miniz_oxide::inflate::decompress_to_vec_zlib(zlib).unwrap();
        assert!(rgb.iter().all(|&c| c == 255));
    }

    #[test]
    fn orients_pixels_like_exif() {
        // 3x2 image, one byte-triple per pixel numbered 1..6 row by row:
        // 1 2 3
        // 4 5 6
        let px: Vec<u8> = (1..=6).flat_map(|v| [v, v, v]).collect();
        let grid = |o| {
            let (v, w, h) = orient(&px, 3, 2, o);
            (v.chunks(3).map(|c| c[0]).collect::<Vec<_>>(), w, h)
        };
        assert_eq!(grid(1), (vec![1, 2, 3, 4, 5, 6], 3, 2));
        assert_eq!(grid(2), (vec![3, 2, 1, 6, 5, 4], 3, 2));
        assert_eq!(grid(3), (vec![6, 5, 4, 3, 2, 1], 3, 2));
        assert_eq!(grid(4), (vec![4, 5, 6, 1, 2, 3], 3, 2));
        assert_eq!(grid(5), (vec![1, 4, 2, 5, 3, 6], 2, 3));
        assert_eq!(grid(6), (vec![4, 1, 5, 2, 6, 3], 2, 3), "90 clockwise");
        assert_eq!(grid(7), (vec![6, 3, 5, 2, 4, 1], 2, 3));
        assert_eq!(grid(8), (vec![3, 6, 2, 5, 1, 4], 2, 3), "90 counter-clockwise");
    }

    #[test]
    fn keeps_every_page_of_a_rotated_tiff() {
        // rotated-pages.tif: page 1 white 16x24, page 2 black 24x16, orientation 6
        let pages = pages_of("rotated-pages.tif");
        let sizes: Vec<_> = pages.iter().map(|p| (p.width, p.height)).collect();
        assert_eq!(sizes, [(24, 16), (16, 24)], "each page turned once, none repeated");
        let first = |p: &Page| match &p.data {
            ImageData::Flate { zlib } => miniz_oxide::inflate::decompress_to_vec_zlib(zlib).unwrap()[0],
            _ => panic!("decoded"),
        };
        assert_eq!((first(&pages[0]), first(&pages[1])), (255, 0), "page 2 is the second page");
    }

    #[test]
    fn writes_pages_as_it_goes_and_keeps_the_old_file_on_failure() {
        let dir = std::env::temp_dir().join(format!("bashtab-pdf-keep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out.pdf");
        std::fs::write(&out, b"previous").unwrap();
        let bad = dir.join("broken.png");
        std::fs::write(&bad, b"not an image").unwrap();
        assert!(images_to_pdf(&[fixture("photo.jpg"), bad], &out).is_err());
        assert_eq!(std::fs::read(&out).unwrap(), b"previous", "old file untouched");
        assert!(!dir.join("out.pdf.tmp").exists(), "temp file cleaned up");
        assert_eq!(images_to_pdf(&[fixture("photo.jpg")], &out), Ok(1));
        assert!(std::fs::read(&out).unwrap().starts_with(b"%PDF-1.4"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_unreadable_files() {
        let bad = std::env::temp_dir().join(format!("bashtab-not-an-image-{}.png", std::process::id()));
        std::fs::write(&bad, b"not an image").unwrap();
        let err = images_to_pdf(&[bad.clone()], &bad.with_extension("pdf")).unwrap_err();
        let _ = std::fs::remove_file(&bad);
        assert!(err.contains("읽을 수 없어요"), "{err}");
    }
}
