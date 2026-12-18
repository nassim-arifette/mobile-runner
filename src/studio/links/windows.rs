//! Create and verify user-only access lists for Studio links on Windows.

use std::path::Path;

/// Checks that `file`, a new link file made by `private_file`, has the
/// access list it was given (protected, one entry that allows this user),
/// on a volume that keeps and enforces access lists (`FILE_PERSISTENT_ACLS`).
/// FAT and exFAT keep none, and accept the list at creation without a word.
pub(super) fn verify_private(file: &std::fs::File) -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;
    // winnt.h
    const FILE_PERSISTENT_ACLS: u32 = 0x8;
    use std::ptr::null_mut;
    let handle = file.as_raw_handle();
    let mut flags = 0;
    // SAFETY: `handle` is an open file; the buffers that are null have size 0.
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            handle,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            &mut flags,
            null_mut(),
            0,
        )
    };
    if ok == 0 {
        let e = std::io::Error::last_os_error();
        return Err(format!("its file system could not be checked: {e}"));
    }
    if flags & FILE_PERSISTENT_ACLS == 0 {
        return Err("its file system does not keep access lists".into());
    }
    let mut descriptor = null_mut();
    // SAFETY: `handle` was opened with `GENERIC_READ`, which includes
    // `READ_CONTROL`; on success the system allocates `descriptor`, freed
    // below.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    if status != 0 {
        let e = std::io::Error::from_raw_os_error(status as i32);
        return Err(format!("its access list could not be read: {e}"));
    }
    let actual = dacl_sddl(descriptor);
    // SAFETY: `descriptor` was allocated by `GetSecurityInfo`.
    unsafe { LocalFree(descriptor) };
    let expected = expected_dacl();
    let (actual, expected) = (
        actual.map_err(|e| e.to_string())?,
        expected.map_err(|e| e.to_string())?,
    );
    let split = |sddl: &str| {
        sddl.strip_prefix("D:")
            .and_then(|rest| rest.split_once('('))
            .map(|(flags, aces)| (flags.contains('P'), aces.to_owned()))
    };
    match (split(&actual), split(&expected)) {
        (Some((true, aces)), Some((_, want))) if aces == want => Ok(()),
        _ => Err(format!("its access list is {actual}, not {expected}")),
    }
}

/// Let Windows normalize the expected ACL, including well-known SID abbreviations.
pub(super) fn expected_dacl() -> std::io::Result<String> {
    private_sddl().and_then(|sddl| with_descriptor(&sddl, dacl_sddl)?)
}

/// The access list that a link file gets on Windows: protected from
/// inheritance, with one entry that allows the user of this process.
fn private_sddl() -> std::io::Result<String> {
    Ok(format!("D:P(A;;FA;;;{})", user_sid()?))
}

/// Calls `f` with the security descriptor that `sddl` describes.
fn with_descriptor<T>(
    sddl: &str,
    f: impl FnOnce(windows_sys::Win32::Security::PSECURITY_DESCRIPTOR) -> T,
) -> std::io::Result<T> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    let sddl: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: `sddl` is a NUL-terminated UTF-16 string; on success the system
    // allocates `descriptor`, which is freed below.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let result = f(descriptor);
    // SAFETY: `descriptor` was allocated by the conversion above.
    unsafe { LocalFree(descriptor) };
    Ok(result)
}

/// The access list of `descriptor`, as SDDL (`D:<flags>(<entry>)...`).
fn dacl_sddl(
    descriptor: windows_sys::Win32::Security::PSECURITY_DESCRIPTOR,
) -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
    let mut text = std::ptr::null_mut();
    // SAFETY: `descriptor` is valid; on success the system allocates `text`,
    // a NUL-terminated UTF-16 string freed below.
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `text` is NUL-terminated, and was allocated above.
    let sddl = unsafe {
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        sddl
    };
    Ok(sddl)
}

/// Creates the new file `path` with an access list that allows only the
/// user of this process (`private_sddl`), set when the file is created, so
/// that no other account can open it at any point. A rename on the same
/// volume keeps it.
pub(super) fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    };
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let (handle, created) = with_descriptor(&private_sddl()?, |descriptor| {
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        // SAFETY: `name` is a NUL-terminated UTF-16 path and `attributes`
        // points to a valid security descriptor for the duration of the
        // call. The share modes are those of `std::fs::File`, which
        // `tempfile` needs to rename the open file.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                &attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        (handle, std::io::Error::last_os_error())
    })?;
    if handle == INVALID_HANDLE_VALUE {
        return Err(created);
    }
    // SAFETY: `handle` is a valid file handle that nothing else owns.
    Ok(unsafe { std::fs::File::from_raw_handle(handle) })
}

/// The SID of the user of this process, as text (`S-1-5-...`).
fn user_sid() -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token = std::ptr::null_mut();
    // SAFETY: the pseudo handle of this process needs no closing; `token` is
    // closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // A `TOKEN_USER` followed by the SID it points to. 256 bytes hold any
    // SID (at most 68 bytes), and `u64`s align it.
    let mut info = [0u64; 32];
    let mut len = 0;
    // SAFETY: `info` is writable for the size given.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            info.as_mut_ptr().cast(),
            std::mem::size_of_val(&info) as u32,
            &mut len,
        )
    };
    let error = std::io::Error::last_os_error();
    // SAFETY: `token` was opened above.
    unsafe { CloseHandle(token) };
    if ok == 0 {
        return Err(error);
    }
    // SAFETY: the call succeeded, so `info` starts with a `TOKEN_USER` whose
    // SID lies inside `info`.
    let sid = unsafe { (*info.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut text = std::ptr::null_mut();
    // SAFETY: `sid` is valid while `info` lives; on success the system
    // allocates `text`, a NUL-terminated UTF-16 string freed below.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `text` is NUL-terminated.
    let sid = unsafe {
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(text, len))
    };
    // SAFETY: `text` was allocated by the conversion above.
    unsafe { LocalFree(text.cast()) };
    Ok(sid)
}
