use std::io;

#[cfg(windows)]
pub(crate) struct ResidentInstance {
    _handle: std::os::windows::io::OwnedHandle,
}

#[cfg(target_os = "macos")]
pub(crate) struct ResidentInstance {
    _file: std::fs::File,
}

impl ResidentInstance {
    pub(crate) fn acquire() -> Result<Self, io::Error> {
        #[cfg(windows)]
        let guard =
            Self::try_acquire(r"Local\Kikyo2.Resident.48CE9DD2-1278-4795-98F8-8AD1C441618D")?;
        #[cfg(target_os = "macos")]
        let guard = {
            let path = Self::focus_request_path()?.with_file_name("resident.lock");
            let directory = path.parent().expect("resident lock has a parent");
            std::fs::create_dir_all(directory)?;
            Self::try_acquire(&path)?
        };
        guard.ok_or_else(|| {
            io::Error::new(io::ErrorKind::AlreadyExists, "Kikyo2 is already running")
        })
    }

    #[cfg(windows)]
    fn try_acquire(name: &str) -> io::Result<Option<Self>> {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
        use windows_sys::Win32::System::Threading::CreateMutexW;

        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // Use the lifetime of the named object for exclusion. No thread owns the mutex.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        Ok((!exists).then_some(Self { _handle: handle }))
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn focus_request_path() -> io::Result<std::path::PathBuf> {
        Ok(std::env::home_dir()
            .ok_or_else(|| io::Error::other("could not locate the user's home directory"))?
            .join("Library/Application Support/Kikyo2/open-settings"))
    }

    #[cfg(target_os = "macos")]
    fn try_acquire(path: &std::path::Path) -> io::Result<Option<Self>> {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW on macOS (Darwin)
        const O_NOFOLLOW: i32 = 0x0100;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(O_NOFOLLOW)
            .open(path)?;
        // Keep the file in place so that all contenders lock the same inode.
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(std::fs::TryLockError::Error(error)) => Err(error),
        }
    }
}
