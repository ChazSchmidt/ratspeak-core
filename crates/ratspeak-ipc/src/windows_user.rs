//! Windows: who this process runs as. The host's pipe is named and guarded by
//! the signed-in user's SID.

use std::ffi::c_void;
use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// The token user SID of `process`, copied out of its token buffer.
pub(crate) fn process_user(process: HANDLE) -> io::Result<Vec<u8>> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: `process` is a valid process handle; `token` is an out-param.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut needed = 0u32;
    // SAFETY: a size query with a null buffer is the documented pattern.
    unsafe { GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed) };
    let mut buffer = vec![0u8; needed as usize];
    // SAFETY: `buffer` holds `needed` bytes as the size query reported.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    // SAFETY: `token` was opened above and is closed exactly once.
    unsafe { CloseHandle(token) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buffer)
}

/// The SID pointer, into the same buffer; a `Vec<u8>` promises no alignment.
pub(crate) fn sid_of(token_user: &[u8]) -> *mut c_void {
    assert!(token_user.len() >= size_of::<TOKEN_USER>());
    // SAFETY: the buffer came from GetTokenInformation(TokenUser) and holds a TOKEN_USER.
    unsafe { ptr::read_unaligned(token_user.as_ptr().cast::<TOKEN_USER>()) }
        .User
        .Sid
}

pub(crate) fn current_user() -> io::Result<Vec<u8>> {
    // SAFETY: the pseudo-handle needs no closing.
    process_user(unsafe { GetCurrentProcess() })
}

/// This process's user SID as text, such as `S-1-5-21-…`.
pub(crate) fn current_user_sid() -> io::Result<String> {
    let user = current_user()?;
    let mut sid_text: *mut u16 = ptr::null_mut();
    // SAFETY: `sid_of` points into `user`, alive for this call.
    if unsafe { ConvertSidToStringSidW(sid_of(&user), &mut sid_text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut len = 0;
    // SAFETY: ConvertSidToStringSidW returns a NUL-terminated string.
    while unsafe { *sid_text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` UTF-16 units were just counted.
    let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(sid_text, len) });
    // SAFETY: allocated by ConvertSidToStringSidW with LocalAlloc.
    unsafe { LocalFree(sid_text.cast()) };
    Ok(sid)
}
