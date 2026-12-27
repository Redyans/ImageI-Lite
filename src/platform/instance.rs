//! Windows single-instance mutex for this application identity.
use std::{io, os::windows::ffi::OsStrExt, ptr::null};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE},
    System::Threading::CreateMutexW,
};

pub(crate) enum ResultState {
    Primary(Instance),
    AlreadyRunning,
}

pub(crate) struct Instance(HANDLE);

impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: this handle was created by CreateMutexW and is owned by this value.
        unsafe { CloseHandle(self.0) };
    }
}

pub(crate) fn acquire() -> io::Result<ResultState> {
    acquire_named("Local\\Redyans.ImageILite.Singleton")
}

fn acquire_named(name: &str) -> io::Result<ResultState> {
    let name: Vec<u16> = std::ffi::OsStr::new(name)
        .encode_wide()
        .chain(Some(0))
        .collect();
    // SAFETY: the mutex name is NUL-terminated and valid for this call.
    let handle = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: GetLastError immediately follows CreateMutexW on this thread.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // SAFETY: the returned existing-mutex handle is owned by this process.
        unsafe { CloseHandle(handle) };
        Ok(ResultState::AlreadyRunning)
    } else {
        Ok(ResultState::Primary(Instance(handle)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutex_rejects_second_instance_and_releases_on_drop() {
        let name = format!("Local\\Redyans.ImageILite.Tests.{}", std::process::id());
        let first = acquire_named(&name).unwrap();
        assert!(matches!(&first, ResultState::Primary(_)));
        let second = acquire_named(&name).unwrap();
        assert!(matches!(second, ResultState::AlreadyRunning));
        drop(first);
        assert!(matches!(
            acquire_named(&name).unwrap(),
            ResultState::Primary(_)
        ));
    }
}
