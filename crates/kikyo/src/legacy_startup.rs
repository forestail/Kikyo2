use std::io;

const MESSAGE: &str = "旧バージョンが起動中のため実行できません";

pub(crate) fn check() -> io::Result<()> {
    #[cfg(windows)]
    let running = is_running()?;
    #[cfg(target_os = "macos")]
    let running = is_running();

    if running {
        show_message();
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, MESSAGE));
    }
    Ok(())
}

#[cfg(windows)]
fn is_running() -> io::Result<bool> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let snapshot = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut found = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    while found != 0 {
        let name_end = entry
            .szExeFile
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(entry.szExeFile.len());
        if entry.th32ProcessID != std::process::id()
            && String::from_utf16_lossy(&entry.szExeFile[..name_end])
                .eq_ignore_ascii_case("kikyo.exe")
        {
            return Ok(true);
        }
        found = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
        Ok(false)
    } else {
        Err(error)
    }
}

#[cfg(windows)]
fn show_message() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_SETFOREGROUND, MessageBoxW,
    };
    use windows_sys::w;

    let message: Vec<_> = MESSAGE.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            message.as_ptr(),
            w!("Kikyo2"),
            MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

#[cfg(target_os = "macos")]
fn is_running() -> bool {
    use objc2_app_kit::NSWorkspace;

    let applications = NSWorkspace::sharedWorkspace().runningApplications();
    (0..applications.count()).any(|index| {
        let app = applications.objectAtIndex(index);
        app.processIdentifier() != std::process::id() as i32
            && !app.isTerminated()
            && (app
                .bundleIdentifier()
                .is_some_and(|id| id.to_string() == "com.forestail.kikyo")
                || app
                    .bundleURL()
                    .and_then(|url| url.lastPathComponent())
                    .is_some_and(|name| name.to_string().eq_ignore_ascii_case("kikyo.app")))
    })
}

#[cfg(target_os = "macos")]
fn show_message() {
    rfd::MessageDialog::new()
        .set_title("Kikyo2")
        .set_description(MESSAGE)
        .set_level(rfd::MessageLevel::Error)
        .show();
}
