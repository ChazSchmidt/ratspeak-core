//! Where the other app is installed, when it is not beside this one. Windows
//! records it: the app's App Paths entry (Ratspeak Core's installer writes
//! one), else the folder Tauri's NSIS installer keeps under
//! `Software\<publisher>\<product>`. Other systems keep no such record.

use std::path::PathBuf;

/// The installed `exe` (for example `ratspeak-core.exe`), per user first.
pub fn registered(exe: &str, publisher: &str, product: &str) -> Option<PathBuf> {
    platform::registered(exe, publisher, product)
}

#[cfg(windows)]
mod platform {
    use std::path::PathBuf;

    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
    };
    use windows::core::HSTRING;

    /// A key's default string value.
    fn default_value(root: HKEY, key: &str) -> Option<String> {
        let mut data = [0u16; 1024];
        let mut size = (data.len() * 2) as u32;
        // SAFETY: writes at most `size` bytes into `data` and the length to `size`.
        let read = unsafe {
            RegGetValueW(
                root,
                &HSTRING::from(key),
                &HSTRING::new(),
                RRF_RT_REG_SZ,
                None,
                Some(data.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if read.is_err() {
            return None;
        }
        let units = (size as usize / 2).min(data.len());
        let value: Vec<u16> = data[..units]
            .iter()
            .copied()
            .take_while(|&unit| unit != 0)
            .collect();
        Some(String::from_utf16_lossy(&value)).filter(|value| !value.is_empty())
    }

    pub(super) fn registered(exe: &str, publisher: &str, product: &str) -> Option<PathBuf> {
        let app_paths = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{exe}");
        let install_dir = format!(r"Software\{publisher}\{product}");
        let roots = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE];
        // A record a removed copy left behind is passed over, not trusted.
        roots
            .into_iter()
            .filter_map(|root| default_value(root, &app_paths))
            .map(|path| PathBuf::from(path.trim_matches('"')))
            .chain(
                roots
                    .into_iter()
                    .filter_map(|root| default_value(root, &install_dir))
                    .map(|dir| PathBuf::from(dir.trim_matches('"')).join(exe)),
            )
            .find(|path| path.is_file())
    }
}

#[cfg(not(windows))]
mod platform {
    use std::path::PathBuf;

    pub(super) fn registered(_: &str, _: &str, _: &str) -> Option<PathBuf> {
        None
    }
}
