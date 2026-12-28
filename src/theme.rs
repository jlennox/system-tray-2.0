//! Colors and fonts that follow the Windows mode (the setting the taskbar and
//! its flyouts use), not the app mode.

use std::ffi::c_void;

use windows::UI::ViewManagement::{UIColorType, UISettings};
use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Gdi::{CLEARTYPE_QUALITY, DEFAULT_CHARSET, FW_NORMAL, LOGFONTW};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::HiDpi::SystemParametersInfoForDpi;
use windows::Win32::UI::WindowsAndMessaging::{NONCLIENTMETRICSW, SPI_GETNONCLIENTMETRICS};
use windows::core::w;

use crate::settings::ThemeSetting;
use crate::win::{AppResult, Context, copy_to_wide_buffer, rgb};

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub background: COLORREF,
    pub text: COLORREF,
    pub secondary_text: COLORREF,
    pub tertiary_text: COLORREF,
    pub hover: COLORREF,
    pub separator: COLORREF,
    pub filter_background: COLORREF,
    pub filter_border: COLORREF,
    /// The fold button at rest.
    pub subtle_fill: COLORREF,
    /// A button hovered inside an already hovered row.
    pub button_hover: COLORREF,
    pub accent: COLORREF,
    pub scroll_thumb: COLORREF,
    /// The window border under the "Higher border contrast" setting.
    pub contrast_border: COLORREF,
}

/// Windows mode, which the taskbar and its flyouts follow. Windows treats a
/// missing value as light.
pub fn system_uses_light_theme() -> bool {
    let mut value = 1u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast::<c_void>()),
            Some(&mut size),
        )
    };
    if status.is_err() {
        log_warn!("theme: RegGetValueW(SystemUsesLightTheme) failed: {status:?} default=light");
        return true;
    }
    value != 0
}

/// Whether the list uses light colors under the chosen theme.
pub fn uses_light_theme(setting: ThemeSetting) -> bool {
    match setting {
        ThemeSetting::Light => true,
        ThemeSetting::Dark => false,
        ThemeSetting::Automatic => system_uses_light_theme(),
    }
}

/// Windows 11 flyout colors (the solid fallbacks used without transparency).
pub fn palette(light: bool) -> Palette {
    let accent = accent_color(light);
    if light {
        Palette {
            background: rgb(0xF9, 0xF9, 0xF9),
            text: rgb(0x1A, 0x1A, 0x1A),
            secondary_text: rgb(0x5F, 0x5F, 0x5F),
            tertiary_text: rgb(0x8B, 0x8B, 0x8B),
            hover: rgb(0xEA, 0xEA, 0xEA),
            separator: rgb(0xE0, 0xE0, 0xE0),
            filter_background: rgb(0xFF, 0xFF, 0xFF),
            filter_border: rgb(0xE0, 0xE0, 0xE0),
            subtle_fill: rgb(0xF1, 0xF1, 0xF1),
            button_hover: rgb(0xDA, 0xDA, 0xDA),
            accent,
            scroll_thumb: rgb(0x8A, 0x8A, 0x8A),
            contrast_border: rgb(0x5F, 0x5F, 0x5F),
        }
    } else {
        Palette {
            background: rgb(0x2C, 0x2C, 0x2C),
            text: rgb(0xFF, 0xFF, 0xFF),
            secondary_text: rgb(0xCF, 0xCF, 0xCF),
            tertiary_text: rgb(0x9A, 0x9A, 0x9A),
            hover: rgb(0x3D, 0x3D, 0x3D),
            separator: rgb(0x40, 0x40, 0x40),
            filter_background: rgb(0x1F, 0x1F, 0x1F),
            filter_border: rgb(0x3A, 0x3A, 0x3A),
            subtle_fill: rgb(0x34, 0x34, 0x34),
            button_hover: rgb(0x4C, 0x4C, 0x4C),
            accent,
            scroll_thumb: rgb(0x9F, 0x9F, 0x9F),
            contrast_border: rgb(0xCF, 0xCF, 0xCF),
        }
    }
}

/// The accent shade Windows 11 controls use for the given mode.
fn accent_color(light: bool) -> COLORREF {
    let shade = if light { UIColorType::AccentDark1 } else { UIColorType::AccentLight2 };
    match UISettings::new().and_then(|settings| settings.GetColorValue(shade)) {
        Ok(color) => rgb(color.R, color.G, color.B),
        Err(error) => {
            log_error!("theme: GetColorValue(accent) failed: {error}");
            if light { rgb(0x00, 0x5F, 0xB8) } else { rgb(0x60, 0xCD, 0xFF) }
        }
    }
}

/// The system message font at `dpi`, which already reflects the user's text size.
pub fn message_font(dpi: u32) -> AppResult<LOGFONTW> {
    let mut metrics = NONCLIENTMETRICSW { cbSize: size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
    unsafe {
        SystemParametersInfoForDpi(
            SPI_GETNONCLIENTMETRICS.0,
            metrics.cbSize,
            Some((&raw mut metrics).cast::<c_void>()),
            0,
            dpi,
        )
    }
    .context("SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS)")?;
    Ok(metrics.lfMessageFont)
}

pub fn glyph_font(pixel_height: i32) -> LOGFONTW {
    let mut font = LOGFONTW {
        lfHeight: -pixel_height,
        lfWeight: FW_NORMAL.0 as i32,
        lfCharSet: DEFAULT_CHARSET,
        lfQuality: CLEARTYPE_QUALITY,
        ..Default::default()
    };
    copy_to_wide_buffer("Segoe Fluent Icons", &mut font.lfFaceName);
    font
}
