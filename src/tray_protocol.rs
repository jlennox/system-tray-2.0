//! The data shell32 sends to the `Shell_TrayWnd` window through WM_COPYDATA
//! when an app calls `Shell_NotifyIcon`.
//!
//! Handles travel as 32-bit values so that 32-bit and 64-bit processes share
//! one layout. This is the same layout alternative shells such as RetroBar and
//! Cairo (ManagedShell) read.

use windows::core::GUID;

pub const TRAY_DATA_SIGNATURE: u32 = 0x3475_3423;

pub const NOTIFY_ADD: u32 = 0;
pub const NOTIFY_MODIFY: u32 = 1;
pub const NOTIFY_DELETE: u32 = 2;
pub const NOTIFY_SET_FOCUS: u32 = 3;
pub const NOTIFY_SET_VERSION: u32 = 4;

pub const FLAG_MESSAGE: u32 = 0x01;
pub const FLAG_ICON: u32 = 0x02;
pub const FLAG_TIP: u32 = 0x04;
pub const FLAG_STATE: u32 = 0x08;
pub const FLAG_GUID: u32 = 0x20;

pub const STATE_HIDDEN: u32 = 0x01;

/// NOTIFYICONDATAW with 32-bit handles.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct NotifyIconData32 {
    pub size: u32,
    pub window: u32,
    pub id: u32,
    pub flags: u32,
    pub callback_message: u32,
    pub icon: u32,
    pub tip: [u16; 128],
    pub state: u32,
    pub state_mask: u32,
    pub info: [u16; 256],
    pub timeout_or_version: u32,
    pub info_title: [u16; 64],
    pub info_flags: u32,
    pub guid_item: GUID,
    pub balloon_icon: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TrayNotifyData {
    pub signature: u32,
    pub message: u32,
    pub icon_data: NotifyIconData32,
}

const _: () = assert!(size_of::<NotifyIconData32>() == 956);
const _: () = assert!(size_of::<TrayNotifyData>() == 964);

const MESSAGE_OFFSET: usize = 4;
const HEADER_SIZE: usize = 8;
const ICON_OFFSET: usize = HEADER_SIZE + 20;

/// Reads the payload into a zeroed structure, so a shorter payload from an
/// older shell32 leaves the newer fields zero instead of reading past the end.
pub fn parse_bytes(bytes: &[u8]) -> Result<TrayNotifyData, String> {
    if bytes.len() < HEADER_SIZE {
        return Err(format!("the payload is only {} bytes", bytes.len()));
    }
    let mut data: TrayNotifyData = unsafe { std::mem::zeroed() };
    let copied = bytes.len().min(size_of::<TrayNotifyData>());
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), (&raw mut data).cast::<u8>(), copied);
    }
    if data.signature != TRAY_DATA_SIGNATURE {
        return Err(format!("unexpected signature {:#010x}", data.signature));
    }
    Ok(data)
}

/// Rewrites the NIM_* message of a payload that `parse_bytes` accepted.
pub fn set_message(payload: &mut [u8], message: u32) {
    payload[MESSAGE_OFFSET..MESSAGE_OFFSET + 4].copy_from_slice(&message.to_le_bytes());
}

/// Rewrites the icon handle of a payload that `parse_bytes` accepted.
pub fn set_icon(payload: &mut [u8], icon: u32) {
    payload[ICON_OFFSET..ICON_OFFSET + 4].copy_from_slice(&icon.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> TrayNotifyData {
        let mut data: TrayNotifyData = unsafe { std::mem::zeroed() };
        data.signature = TRAY_DATA_SIGNATURE;
        data.message = NOTIFY_MODIFY;
        data.icon_data.size = size_of::<NotifyIconData32>() as u32;
        data.icon_data.window = 0x0001_0198;
        data.icon_data.id = 7;
        data.icon_data.flags = FLAG_TIP | FLAG_GUID;
        data.icon_data.tip[0] = u16::from(b'h');
        data.icon_data.tip[1] = u16::from(b'i');
        data.icon_data.timeout_or_version = 4;
        data.icon_data.guid_item = GUID::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        data.icon_data.balloon_icon = 0xDEAD;
        data
    }

    fn bytes_of(data: &TrayNotifyData) -> Vec<u8> {
        let pointer = (data as *const TrayNotifyData).cast::<u8>();
        unsafe { std::slice::from_raw_parts(pointer, size_of::<TrayNotifyData>()) }.to_vec()
    }

    #[test]
    fn round_trips_every_field() {
        let parsed = parse_bytes(&bytes_of(&sample())).expect("the sample parses");
        assert_eq!(parsed.message, NOTIFY_MODIFY);
        assert_eq!(parsed.icon_data.window, 0x0001_0198);
        assert_eq!(parsed.icon_data.id, 7);
        assert_eq!(&parsed.icon_data.tip[..3], &[104, 105, 0]);
        assert_eq!(parsed.icon_data.timeout_or_version, 4);
        assert_eq!(parsed.icon_data.guid_item.to_u128(), 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        assert_eq!(parsed.icon_data.balloon_icon, 0xDEAD);
    }

    #[test]
    fn field_offsets_match_the_32_bit_notifyicondata() {
        let data = sample();
        let base = (&raw const data.icon_data) as usize;
        assert_eq!((&raw const data.icon_data.tip) as usize - base, 24);
        assert_eq!((&raw const data.icon_data.timeout_or_version) as usize - base, 800);
        assert_eq!((&raw const data.icon_data.guid_item) as usize - base, 936);
    }

    #[test]
    fn short_payload_zero_fills_the_rest() {
        let bytes = bytes_of(&sample());
        let parsed = parse_bytes(&bytes[..HEADER_SIZE + 24]).expect("a truncated payload parses");
        assert_eq!(parsed.icon_data.id, 7);
        assert_eq!(parsed.icon_data.tip[0], 0);
        assert_eq!(parsed.icon_data.balloon_icon, 0);
    }

    #[test]
    fn rejects_a_wrong_signature() {
        let mut bytes = bytes_of(&sample());
        bytes[0] = 0;
        assert!(parse_bytes(&bytes).is_err());
    }

    #[test]
    fn rejects_a_payload_shorter_than_the_header() {
        assert!(parse_bytes(&[0x23, 0x34]).is_err());
    }

    #[test]
    fn set_message_rewrites_the_message() {
        let mut bytes = bytes_of(&sample());
        set_message(&mut bytes, NOTIFY_ADD);
        assert_eq!(parse_bytes(&bytes).expect("still parses").message, NOTIFY_ADD);
    }

    #[test]
    fn set_icon_rewrites_only_the_icon() {
        let mut bytes = bytes_of(&sample());
        set_icon(&mut bytes, 0x0004_1F2E);
        let parsed = parse_bytes(&bytes).expect("still parses");
        assert_eq!(parsed.icon_data.icon, 0x0004_1F2E);
        assert_eq!(parsed.icon_data.callback_message, 0);
        assert_eq!(parsed.icon_data.tip[0], u16::from(b'h'));
    }
}
