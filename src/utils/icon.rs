//! The ICO group in resources/panereel.rc. LR_SHARED keeps handles valid
//! for both the shell and the settings window across DPI changes.
use windows::{
    core::{Result, PCWSTR},
    Win32::{
        System::LibraryLoader::GetModuleHandleW,
        UI::{HiDpi::GetSystemMetricsForDpi, WindowsAndMessaging::*},
    },
};

pub fn load(small: bool, dpi: u32) -> Result<HICON> {
    unsafe {
        let size = GetSystemMetricsForDpi(if small { SM_CXSMICON } else { SM_CXICON }, dpi);
        let icon = LoadImageW(
            GetModuleHandleW(None)?,
            PCWSTR(101 as *const u16),
            IMAGE_ICON,
            size,
            size,
            LR_SHARED,
        )?;
        Ok(HICON(icon.0))
    }
}
