//! The "이미지 변환" page: the image tools, which convert_ui runs.

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;

use crate::app::*;
use crate::convert_ui::*;
use crate::list_page::*;

pub(crate) fn open() {
    show(Some(Page::Images));
}

pub(crate) unsafe fn paint(dc: HDC, body: &RECT) {
    let hint = "클릭해서 이미지를 고르거나, 이미지 파일을 이 창에 끌어다 놓으세요";
    let f = paint_frame(dc, body, "이미지 변환", hint, &[]);
    f.paint_list(dc, rows_h(Tool::ALL.len()) + scale(14), |y| {
        for (i, tool) in Tool::ALL.into_iter().enumerate() {
            let line = match tool {
                Tool::Pdf => "JPG·PNG·WebP·HEIC 등을 PDF로",
                Tool::Tiff => "여러 장을 TIFF 한 파일로",
                Tool::Jpg => "이미지를 JPG로 (TIFF는 쪽마다)",
            };
            let note = match app().converting {
                Some(t) if t == tool => if tool == Tool::Jpg { "바꾸는 중…" } else { "만드는 중…" },
                _ => "",
            };
            f.paint_card(dc, y, i, tool.title(), note, line, HomeItem::Convert(tool));
        }
    });
}
