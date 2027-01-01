use crate::{image_pdf::flatten, DocumentError};
use image::RgbaImage;
use ritsukage_locale::tr;
use windows_sys::Win32::{
    Foundation::GlobalFree,
    Graphics::Gdi::*,
    Storage::Xps::{AbortDoc, EndDoc, EndPage, StartDocW, StartPage, DOCINFOW},
    UI::{Controls::Dialogs::*, Input::KeyboardAndMouse::GetActiveWindow},
};

struct Dialog(PRINTDLGW);

impl Drop for Dialog {
    fn drop(&mut self) {
        unsafe {
            if !self.0.hDC.is_null() {
                DeleteDC(self.0.hDC);
            }
            for handle in [self.0.hDevMode, self.0.hDevNames] {
                if !handle.is_null() {
                    GlobalFree(handle);
                }
            }
        }
    }
}

fn failed(action: &str) -> DocumentError {
    DocumentError::Print(tr!(
        print_action_with_error,
        action,
        std::io::Error::last_os_error()
    ))
}

fn placement(
    image: &RgbaImage,
    available: [i32; 2],
    dpi: [i32; 2],
) -> Result<[i32; 4], DocumentError> {
    let [w, h] = available;
    let [dx, dy] = dpi;
    if w <= 0 || h <= 0 || dx <= 0 || dy <= 0 {
        return Err(DocumentError::Print(tr!(print_area_unavailable).into()));
    }
    let iw = f64::from(image.width()) * f64::from(dx) / 96.;
    let ih = f64::from(image.height()) * f64::from(dy) / 96.;
    let scale = (w as f64 / iw).min(h as f64 / ih).min(1.);
    let width = ((iw * scale).round() as i32).max(1);
    let height = ((ih * scale).round() as i32).max(1);
    Ok([(w - width) / 2, (h - height) / 2, width, height])
}

pub(super) fn show_dialog(image: &RgbaImage, title: &str) -> Result<bool, DocumentError> {
    let mut dialog = Dialog(PRINTDLGW {
        lStructSize: size_of::<PRINTDLGW>() as u32,
        hwndOwner: unsafe { GetActiveWindow() },
        Flags: PD_RETURNDC
            | PD_NOSELECTION
            | PD_NOPAGENUMS
            | PD_HIDEPRINTTOFILE
            | PD_USEDEVMODECOPIESANDCOLLATE,
        nMinPage: 1,
        nMaxPage: 1,
        nFromPage: 1,
        nToPage: 1,
        nCopies: 1,
        ..Default::default()
    });
    unsafe {
        if PrintDlgW(&mut dialog.0) == 0 {
            let code = CommDlgExtendedError();
            if code == 0 {
                return Ok(false);
            }
            return Err(DocumentError::Print(tr!(print_dialog_open_failed, code)));
        }
        let dc = dialog.0.hDC;
        let [x, y, w, h] = placement(
            image,
            [
                GetDeviceCaps(dc, HORZRES as i32),
                GetDeviceCaps(dc, VERTRES as i32),
            ],
            [
                GetDeviceCaps(dc, LOGPIXELSX as i32),
                GetDeviceCaps(dc, LOGPIXELSY as i32),
            ],
        )?;
        let name: Vec<_> = title.encode_utf16().chain([0]).collect();
        let job = DOCINFOW {
            cbSize: size_of::<DOCINFOW>() as i32,
            lpszDocName: name.as_ptr(),
            ..Default::default()
        };
        let mut bgra = Vec::with_capacity(image.len());
        for pixel in image.pixels() {
            let [r, g, b] = flatten(&pixel.0, [255; 3]);
            bgra.extend_from_slice(&[b, g, r, 255]);
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: image.width() as i32,
                biHeight: -(image.height() as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: bgra.len() as u32,
                ..Default::default()
            },
            ..Default::default()
        };
        if StartDocW(dc, &job) <= 0 {
            return Err(failed(tr!(print_job_creation_failed)));
        }
        let result = (|| {
            if StartPage(dc) <= 0 {
                return Err(failed(tr!(print_page_start_failed)));
            }
            SetStretchBltMode(dc, HALFTONE);
            SetBrushOrgEx(dc, 0, 0, std::ptr::null_mut());
            let rows = StretchDIBits(
                dc,
                x,
                y,
                w,
                h,
                0,
                0,
                image.width() as i32,
                image.height() as i32,
                bgra.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            if rows == 0 || rows == -1 {
                return Err(failed(tr!(could_not_draw_the_image)));
            }
            if EndPage(dc) <= 0 || EndDoc(dc) <= 0 {
                return Err(failed(tr!(print_job_submission_failed)));
            }
            Ok(true)
        })();
        if result.is_err() {
            AbortDoc(dc);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn placement_respects_non_square_printer_dpi_and_centers_in_printable_bounds() {
        let image = RgbaImage::new(96, 192);
        assert_eq!(
            placement(&image, [400, 1200], [600, 300]).unwrap(),
            [0, 400, 400, 400]
        );
        assert_eq!(
            placement(&image, [1000, 1000], [600, 300]).unwrap(),
            [200, 200, 600, 600]
        );
    }
}
