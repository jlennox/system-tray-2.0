//! Draws our own tray icon: a small bulleted-list glyph, pixel-aligned so it
//! stays crisp at every icon size.

use std::ffi::c_void;

use windows::Win32::Foundation::TRUE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};

use crate::gdi::{OwnedIcon, delete_object};
use crate::win::{AppResult, Context};

/// The glyph as rectangles (left, top, right, bottom) in pixels.
pub fn list_glyph(size: i32) -> Vec<(i32, i32, i32, i32)> {
    let stroke = ((size as f32) / 8.0).round().max(1.0) as i32;
    let between = ((size as f32) * 0.1875).round().max(1.0) as i32;
    let margin = ((size as f32) * 0.125).round() as i32;
    let total = 3 * stroke + 2 * between;
    let top = (size - total) / 2;
    let mut rectangles = Vec::new();
    for row in 0..3 {
        let y = top + row * (stroke + between);
        rectangles.push((margin, y, margin + stroke, y + stroke));
        rectangles.push((margin + 2 * stroke, y, size - margin, y + stroke));
    }
    rectangles
}

pub fn create_list_icon(size: i32, light_taskbar: bool) -> AppResult<OwnedIcon> {
    let (red, green, blue) = if light_taskbar { (0x1A, 0x1A, 0x1A) } else { (0xFF, 0xFF, 0xFF) };
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let color = unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) }
        .context("CreateDIBSection for the tray icon")?;
    let pixels = unsafe { std::slice::from_raw_parts_mut(bits.cast::<u8>(), (size * size * 4) as usize) };
    pixels.fill(0);
    for (left, top, right, bottom) in list_glyph(size) {
        for y in top..bottom {
            for x in left..right {
                let offset = ((y * size + x) * 4) as usize;
                pixels[offset..offset + 4].copy_from_slice(&[blue, green, red, 0xFF]);
            }
        }
    }
    // With an alpha channel present the mask is ignored, but it must exist.
    let mask_bytes = vec![0u8; (((size + 15) / 16) * 2 * size) as usize];
    let mask = unsafe { CreateBitmap(size, size, 1, 1, Some(mask_bytes.as_ptr().cast())) };
    let icon_info = ICONINFO { fIcon: TRUE, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
    let icon = unsafe { CreateIconIndirect(&icon_info) };
    delete_object(color.into());
    delete_object(mask.into());
    icon.map(OwnedIcon::from_handle).context("CreateIconIndirect for the tray icon")
}

#[cfg(test)]
mod tests {
    use super::list_glyph;

    #[test]
    fn glyph_fits_inside_the_icon() {
        for size in [16, 20, 24, 32, 40, 48] {
            for (left, top, right, bottom) in list_glyph(size) {
                assert!(left >= 0 && top >= 0 && right <= size && bottom <= size, "size {size}");
                assert!(left < right && top < bottom, "size {size}");
            }
        }
    }
}
