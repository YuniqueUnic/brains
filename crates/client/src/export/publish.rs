//! Publish a completed staging directory and keep any competing destination intact.

use std::{io, path::Path};

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
pub(super) fn publish_dir_no_replace(staging: &Path, dest: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;

    renameat_with(CWD, staging, CWD, dest, RenameFlags::NOREPLACE).map_err(|error| {
        if [Errno::INVAL, Errno::NOTSUP, Errno::OPNOTSUPP, Errno::NOSYS].contains(&error) {
            io::Error::new(
                io::ErrorKind::Unsupported,
                format!(
                    "atomic no-replace directory rename is unsupported on this filesystem ({error})"
                ),
            )
        } else {
            error.into()
        }
    })
}

#[cfg(windows)]
pub(super) fn publish_dir_no_replace(staging: &Path, dest: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Foundation::MAX_PATH;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
        // Normalize the whole Win32 path before adding a long-path prefix. Explicit
        // verbatim paths retain their spelling, including any trailing dots or spaces.
        let absolute = std::path::absolute(path)?;
        let mut wide: Vec<u16> = absolute.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if wide.len() >= MAX_PATH as usize
            && let Some(Component::Prefix(prefix)) = absolute.components().next()
        {
            match prefix.kind() {
                Prefix::Disk(_) => {
                    wide.splice(..0, r"\\?\".encode_utf16());
                }
                Prefix::UNC(..) => {
                    wide.splice(..2, r"\\?\UNC\".encode_utf16());
                }
                _ => {}
            }
        }
        wide.push(0);
        Ok(wide)
    }

    let staging = wide_path(staging)?;
    let dest = wide_path(dest)?;
    // SAFETY: Both buffers are NUL-terminated and alive for the call. Zero flags permit
    // neither replacement nor a copy to another volume.
    if unsafe { MoveFileExW(staging.as_ptr(), dest.as_ptr(), 0) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    windows
)))]
pub(super) fn publish_dir_no_replace(_staging: &Path, _dest: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "atomic no-replace directory rename is unsupported on this platform",
    ))
}
