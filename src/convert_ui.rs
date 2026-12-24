//! The image tools on the home page: file dialogs, worker thread, result.

use std::mem::{size_of, zeroed};
use std::path::{Path, PathBuf};
use std::ptr::null;

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::*;
use crate::folders::*;
use crate::paint::*;
use crate::pdf;
use crate::win::*;

pub(crate) const WM_CONVERT_DONE: u32 = WM_APP + 1;

/// The image tools on the home tab (and the drop menu).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Tool {
    Pdf,
    Tiff,
    Jpg,
}

impl Tool {
    pub(crate) const ALL: [Tool; 3] = [Tool::Pdf, Tool::Tiff, Tool::Jpg];

    /// Card title and message box caption.
    pub(crate) fn title(self) -> &'static str {
        match self {
            Tool::Pdf => "PDF 만들기",
            Tool::Tiff => "TIFF 만들기",
            Tool::Jpg => "JPG로 바꾸기",
        }
    }

    pub(crate) fn format(self) -> &'static str {
        match self {
            Tool::Pdf => "PDF",
            Tool::Tiff => "TIFF",
            Tool::Jpg => "JPG",
        }
    }
}

/// What a finished conversion hands back from its worker thread.
struct Done {
    tool: Tool,
    out: PathBuf,                  // the file made, or the JPG folder
    result: Result<usize, String>, // pages (PDF, TIFF) or files (JPG) made
    skipped: Vec<PathBuf>,         // not images
    already_jpeg: Vec<PathBuf>,    // left out of JPG로 바꾸기
}

static CONVERT_RESULT: std::sync::Mutex<Option<Done>> = std::sync::Mutex::new(None);

/// File names for a message: the first few, then how many more.
fn name_list(paths: &[PathBuf]) -> String {
    let mut names: Vec<String> = paths.iter().take(5).map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
    if paths.len() > 5 {
        names.push(format!("외 {}개", paths.len() - 5));
    }
    names.join(", ")
}

pub(crate) fn busy_message(tool: Tool) -> String {
    let doing = match tool {
        Tool::Jpg => "JPG로 바꾸는".to_string(),
        _ => format!("{}를 만드는", tool.format()),
    };
    format!("{doing} 중이에요. 끝난 다음 다시 해 주세요.")
}

/// An image card on the home tab: pick images, then hand them to `tool`.
pub(crate) fn pick_images(tool: Tool) {
    let a = app();
    if let Some(running) = a.converting {
        message_box(&busy_message(running));
        return;
    }
    let exts: Vec<String> = pdf::IMAGE_EXTS.iter().chain(&pdf::RAW_EXTS).map(|e| format!("*.{e}")).collect();
    let filter = wide(&format!("이미지 ({0})\0{0}\0모든 파일 (*.*)\0*.*\0", exts.join(";")));
    let title = wide(match tool {
        Tool::Pdf => "PDF로 묶을 이미지를 고르세요 (여러 개 선택 가능)",
        Tool::Tiff => "TIFF 한 파일로 묶을 이미지를 고르세요 (여러 개 선택 가능)",
        Tool::Jpg => "JPG로 바꿀 이미지를 고르세요 (여러 개 선택 가능)",
    });
    let mut buf = vec![0u16; 64 * 1024];
    let mut ofn: OPENFILENAMEW = unsafe { zeroed() };
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = a.main;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_ALLOWMULTISELECT | OFN_EXPLORER | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY;
    if !file_dialog(&mut ofn, false) {
        return;
    }
    // one file: its full path; several: the folder, then each name
    let parts: Vec<String> = buf.split(|&c| c == 0).take_while(|s| !s.is_empty()).map(String::from_utf16_lossy).collect();
    let files: Vec<PathBuf> = match parts.as_slice() {
        [] => return,
        [one] => vec![PathBuf::from(one)],
        [dir, names @ ..] => names.iter().map(|n| Path::new(dir).join(n)).collect(),
    };
    if let Some((images, skipped)) = images_of(files) {
        convert(tool, images, skipped);
    }
}

/// Run an open or save dialog; false on cancel. The open dialog moves the
/// process's current folder (which would keep that folder locked while we
/// run), so it is put back; a full name buffer is reported, not ignored.
pub(crate) fn file_dialog(ofn: &mut OPENFILENAMEW, save: bool) -> bool {
    let cwd = std::env::current_dir().ok();
    let ok = unsafe { if save { GetSaveFileNameW(ofn) } else { GetOpenFileNameW(ofn) } } != 0;
    if let Some(dir) = cwd {
        let _ = std::env::set_current_dir(dir);
    }
    if !ok && unsafe { CommDlgExtendedError() } == FNERR_BUFFERTOOSMALL {
        message_box("파일을 너무 많이 골랐어요. 나눠서 골라 주세요.");
    }
    ok
}

/// The `files` that really are images (judged by their bytes, not their
/// names), and the rest; None, after saying so, if none are.
pub(crate) fn images_of(files: Vec<PathBuf>) -> Option<(Vec<PathBuf>, Vec<PathBuf>)> {
    if files.is_empty() {
        return None;
    }
    let (images, skipped): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|p| pdf::is_image(p));
    if images.is_empty() {
        message_box(&format!("이미지 파일이 아니에요.\n{}", name_list(&skipped)));
        return None;
    }
    Some((images, skipped))
}

/// The suggested name for a PDF or TIFF of `images` (sorted): the first
/// one's, with `ext`. A TIFF named like an input gets "_합본" so the
/// suggestion never points at one of the files being read.
fn default_name(images: &[PathBuf], ext: &str) -> String {
    let first = &images[0];
    let stem = first.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "images".into());
    let name = format!("{stem}.{ext}");
    let same = first.with_file_name(&name).to_string_lossy().to_lowercase();
    if images.iter().any(|p| p.to_string_lossy().to_lowercase() == same) {
        format!("{stem}_합본.{ext}")
    } else {
        name
    }
}

/// Ask where to save the PDF or TIFF of `images`; None on cancel.
fn ask_save_path(tool: Tool, images: &[PathBuf]) -> Option<PathBuf> {
    let (ext, filter) = match tool {
        Tool::Tiff => ("tif", "TIFF (*.tif;*.tiff)\0*.tif;*.tiff\0"),
        _ => ("pdf", "PDF (*.pdf)\0*.pdf\0"),
    };
    let dir = images[0].parent().map(Path::to_path_buf).unwrap_or_default();
    let mut buf = vec![0u16; 1024];
    let name: Vec<u16> = default_name(images, ext).encode_utf16().collect();
    buf[..name.len().min(1023)].copy_from_slice(&name[..name.len().min(1023)]);
    let filter = wide(filter);
    let title = wide(&format!("{} 저장 ({}개 이미지)", tool.format(), images.len()));
    let dir_w = wide(&dir.to_string_lossy());
    let ext = wide(ext);
    let mut ofn: OPENFILENAMEW = unsafe { zeroed() };
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = app().main;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrInitialDir = dir_w.as_ptr();
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrDefExt = ext.as_ptr();
    ofn.Flags = OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY | OFN_NOCHANGEDIR;
    if !file_dialog(&mut ofn, true) {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

/// Sort `images` by name, ask where the result goes (a file for PDF and
/// TIFF, a folder for JPG), then convert on a worker thread;
/// WM_CONVERT_DONE reports back. `skipped` (not images) are only reported.
pub(crate) fn convert(tool: Tool, mut images: Vec<PathBuf>, skipped: Vec<PathBuf>) {
    let a = app();
    if a.converting.is_some() || images.is_empty() {
        return;
    }
    pdf::sort_paths(&mut images);
    let out = match tool {
        Tool::Pdf | Tool::Tiff => ask_save_path(tool, &images),
        Tool::Jpg => browse_folder("JPG를 저장할 폴더를 고르세요", images[0].parent()).map(PathBuf::from),
    };
    let Some(out) = out else { return };
    a.converting = Some(tool);
    refresh();
    let main = a.main as isize;
    dlog(&format!("{tool:?}: {} image(s) -> {}", images.len(), out.display()));
    std::thread::spawn(move || {
        let (result, already_jpeg) = match tool {
            Tool::Pdf => (pdf::images_to_pdf(&images, &out), Vec::new()),
            Tool::Tiff => (crate::convert::images_to_tiff(&images, &out), Vec::new()),
            Tool::Jpg => match crate::convert::images_to_jpgs(&images, &out) {
                Ok(r) => (Ok(r.made.len()), r.already_jpeg),
                Err(e) => (Err(e), Vec::new()),
            },
        };
        *CONVERT_RESULT.lock().unwrap() = Some(Done { tool, out, result, skipped, already_jpeg });
        unsafe { PostMessageW(main as HWND, WM_CONVERT_DONE, 0, 0) };
    });
}

pub(crate) fn convert_done() {
    let a = app();
    a.converting = None;
    refresh();
    let Some(Done { tool, out, result, skipped, already_jpeg }) = CONVERT_RESULT.lock().unwrap().take() else { return };
    let mut notes = String::new();
    if !skipped.is_empty() {
        notes += &format!("\n\n이미지가 아니라서 뺀 파일 {}개: {}", skipped.len(), name_list(&skipped));
    }
    if !already_jpeg.is_empty() {
        notes += &format!("\n\n이미 JPG라서 뺀 파일 {}개: {}", already_jpeg.len(), name_list(&already_jpeg));
    }
    let ask = |msg: String, flags: MESSAGEBOX_STYLE| unsafe {
        MessageBoxW(a.main, wide(&msg).as_ptr(), wide(tool.title()).as_ptr(), flags | MB_ICONINFORMATION) == IDYES
    };
    let open = |p: &Path| unsafe {
        ShellExecuteW(a.main, wide("open").as_ptr(), wide(&p.to_string_lossy()).as_ptr(), null(), null(), SW_SHOWNORMAL);
    };
    match (tool, result) {
        (_, Err(e)) => message_box(&format!("{}를 만들지 못했어요.\n{e}{notes}", tool.format())),
        (Tool::Jpg, Ok(0)) => {
            ask(format!("JPG로 바꿀 이미지가 없어요.{notes}"), MB_OK);
        }
        (Tool::Jpg, Ok(n)) => {
            if ask(format!("JPG {n}개를 만들었어요.\n{}{notes}\n\n폴더를 열까요?", out.display()), MB_YESNO) {
                open(&out);
            }
        }
        (_, Ok(pages)) => {
            if ask(format!("{}를 만들었어요 ({pages}쪽).\n{}{notes}\n\n지금 열까요?", tool.format(), out.display()), MB_YESNO) {
                open(&out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggests_a_tiff_name_that_is_not_an_input() {
        let paths = |names: &[&str]| names.iter().map(|n| Path::new(r"C:\scans").join(n)).collect::<Vec<_>>();
        assert_eq!(default_name(&paths(&["a.jpg", "b.jpg"]), "tif"), "a.tif");
        assert_eq!(default_name(&paths(&["a.tif", "b.tif"]), "tif"), "a_합본.tif");
        assert_eq!(default_name(&paths(&["A.TIF", "b.tif"]), "tif"), "A_합본.tif", "case-insensitive, like Windows");
        assert_eq!(default_name(&paths(&["a.png", "a.tif"]), "tif"), "a_합본.tif", "any input, not just the first");
        assert_eq!(default_name(&paths(&["a.tif"]), "pdf"), "a.pdf");
    }

    #[test]
    fn says_which_conversion_is_running() {
        assert_eq!(busy_message(Tool::Pdf), "PDF를 만드는 중이에요. 끝난 다음 다시 해 주세요.");
        assert_eq!(busy_message(Tool::Tiff), "TIFF를 만드는 중이에요. 끝난 다음 다시 해 주세요.");
        assert_eq!(busy_message(Tool::Jpg), "JPG로 바꾸는 중이에요. 끝난 다음 다시 해 주세요.");
    }
}
