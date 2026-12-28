//! Owned GDI/USER objects and the drawing helpers the flyout uses.

use std::ffi::c_void;

use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, CreateFontIndirectW,
    CreateSolidBrush, DC_BRUSH, DC_PEN, DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DeleteDC, DeleteObject, DrawTextW,
    FillRect, GetDC, GetStockObject, GetTextExtentPoint32W, GetTextMetricsW, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ,
    LOGFONTW, NULL_PEN, ReleaseDC, RoundRect, SelectObject, SetDCBrushColor, SetDCPenColor, SetTextColor,
    TEXTMETRICW,
};
use windows::Win32::UI::WindowsAndMessaging::{CopyIcon, DestroyIcon, HICON};

use crate::win::{AppResult, Context, utf16};

pub struct OwnedIcon(HICON);

// Icons belong to the process, not to the thread that created them, so one
// copied on one thread can be used and destroyed on another.
unsafe impl Send for OwnedIcon {}

impl OwnedIcon {
    pub fn from_handle(handle: HICON) -> Self {
        Self(handle)
    }

    /// Copies an icon that belongs to another process, so it stays valid
    /// after that process destroys or replaces its own.
    pub fn copy_of(handle: HICON) -> AppResult<Self> {
        unsafe { CopyIcon(handle) }.map(Self).context("CopyIcon")
    }

    pub fn handle(&self) -> HICON {
        self.0
    }
}

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        if let Err(error) = unsafe { DestroyIcon(self.0) } {
            log_warn!("gdi: DestroyIcon failed: {error}");
        }
    }
}

pub struct OwnedFont(HFONT);

impl OwnedFont {
    pub fn create(description: &LOGFONTW) -> AppResult<Self> {
        let font = unsafe { CreateFontIndirectW(description) };
        if font.is_invalid() {
            return Err("CreateFontIndirectW failed.".to_string());
        }
        Ok(Self(font))
    }

    pub fn handle(&self) -> HFONT {
        self.0
    }
}

impl Drop for OwnedFont {
    fn drop(&mut self) {
        delete_object(self.0.into());
    }
}

pub struct OwnedBrush(HBRUSH);

impl OwnedBrush {
    pub fn solid(color: COLORREF) -> AppResult<Self> {
        let brush = unsafe { CreateSolidBrush(color) };
        if brush.is_invalid() {
            return Err("CreateSolidBrush failed.".to_string());
        }
        Ok(Self(brush))
    }

    pub fn handle(&self) -> HBRUSH {
        self.0
    }
}

impl Drop for OwnedBrush {
    fn drop(&mut self) {
        delete_object(self.0.into());
    }
}

pub fn delete_object(object: HGDIOBJ) {
    if !unsafe { DeleteObject(object) }.as_bool() {
        log_warn!("gdi: DeleteObject failed");
    }
}

/// A memory DC with a top-down 32-bit DIB selected into it.
pub struct MemoryCanvas {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl MemoryCanvas {
    pub fn new(width: i32, height: i32) -> AppResult<Self> {
        if width <= 0 || height <= 0 {
            return Err(format!("Invalid canvas size {width}x{height}."));
        }
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.is_invalid() {
            return Err("CreateCompatibleDC failed.".to_string());
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bitmap = match unsafe { CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) } {
            Ok(bitmap) => bitmap,
            Err(error) => {
                if !unsafe { DeleteDC(dc) }.as_bool() {
                    log_warn!("gdi: DeleteDC failed");
                }
                return Err(format!("CreateDIBSection failed: {error}"));
            }
        };
        let previous = unsafe { SelectObject(dc, bitmap.into()) };
        Ok(Self { dc, bitmap, previous, bits: bits.cast(), width, height })
    }

    pub fn dc(&self) -> HDC {
        self.dc
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    /// BGRA pixels, top row first.
    pub fn pixels(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.bits, (self.width * self.height * 4) as usize) }
    }
}

impl Drop for MemoryCanvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            delete_object(self.bitmap.into());
            if !DeleteDC(self.dc).as_bool() {
                log_warn!("gdi: DeleteDC failed");
            }
        }
    }
}

pub fn fill_rect(dc: HDC, rect: &RECT, color: COLORREF) {
    unsafe {
        SetDCBrushColor(dc, color);
        FillRect(dc, rect, HBRUSH(GetStockObject(DC_BRUSH).0));
    }
}

pub fn fill_round_rect(dc: HDC, rect: &RECT, radius: i32, fill: COLORREF, border: Option<COLORREF>) {
    unsafe {
        let previous_brush = SelectObject(dc, GetStockObject(DC_BRUSH));
        SetDCBrushColor(dc, fill);
        // Without a pen GDI leaves out the right and bottom edge, so grow by one pixel.
        let (previous_pen, extra) = match border {
            Some(color) => {
                let previous = SelectObject(dc, GetStockObject(DC_PEN));
                SetDCPenColor(dc, color);
                (previous, 0)
            }
            None => (SelectObject(dc, GetStockObject(NULL_PEN)), 1),
        };
        let diameter = radius * 2;
        if !RoundRect(dc, rect.left, rect.top, rect.right + extra, rect.bottom + extra, diameter, diameter).as_bool() {
            log_warn!("gdi: RoundRect failed");
        }
        SelectObject(dc, previous_pen);
        SelectObject(dc, previous_brush);
    }
}

pub fn draw_text(dc: HDC, text: &str, rect: &RECT, color: COLORREF, font: HFONT, format: DRAW_TEXT_FORMAT) {
    if text.is_empty() {
        return;
    }
    let mut units = utf16(text);
    let mut bounds = *rect;
    unsafe {
        let previous_font = SelectObject(dc, font.into());
        SetTextColor(dc, color);
        DrawTextW(dc, &mut units, &mut bounds, format);
        SelectObject(dc, previous_font);
    }
}

pub fn text_width(dc: HDC, text: &str, font: HFONT) -> i32 {
    let units = utf16(text);
    let mut size = SIZE::default();
    unsafe {
        let previous_font = SelectObject(dc, font.into());
        if !GetTextExtentPoint32W(dc, &units, &mut size).as_bool() {
            log_warn!("gdi: GetTextExtentPoint32W failed");
        }
        SelectObject(dc, previous_font);
    }
    size.cx
}

pub fn font_height(font: HFONT) -> AppResult<i32> {
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err("GetDC failed.".to_string());
        }
        let previous_font = SelectObject(screen, font.into());
        let mut metrics = TEXTMETRICW::default();
        let succeeded = GetTextMetricsW(screen, &mut metrics).as_bool();
        SelectObject(screen, previous_font);
        ReleaseDC(None, screen);
        if !succeeded {
            return Err("GetTextMetricsW failed.".to_string());
        }
        Ok(metrics.tmHeight)
    }
}
