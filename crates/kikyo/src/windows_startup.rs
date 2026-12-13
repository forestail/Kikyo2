use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR,
};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows_sys::w;

const RUN_KEY: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const ENTRY: *const u16 = w!("Kikyo2");
const MAX_COMMAND: usize = 260;

pub(crate) fn registered() -> io::Result<bool> {
    Ok(read(RUN_KEY)?.is_some())
}

pub(crate) fn run(args: &[std::ffi::OsString]) -> Result<(), Box<dyn std::error::Error>> {
    let action = args.first().and_then(|arg| arg.to_str());
    match (action, &args[args.len().min(1)..]) {
        (Some("status"), []) => {
            if let Some(command) = read(RUN_KEY)? {
                println!("registered: {}", String::from_utf16_lossy(&command));
            } else {
                println!("not registered");
            }
        }
        (Some("disable"), []) => remove(RUN_KEY)?,
        (Some("enable"), options) if options.len() <= 1 => {
            let settings = options.first().map(std::path::absolute).transpose()?;
            let text = settings.as_deref().map(std::fs::read_to_string).transpose()?.unwrap_or_default();
            crate::windows::parse_selection(&text)?.read(settings.as_deref())?.compile()?;
            let command = command_line(&std::env::current_exe()?, settings.as_deref())?;
            write(RUN_KEY, &command)?;
        }
        _ => return Err("usage: kikyo2 --login-startup status|disable or --login-startup enable [settings-file]".into()),
    }
    Ok(())
}

// Both arguments are absolute file paths. Windows file names cannot contain
// quotes, and neither argument can end with a directory separator.
fn command_line(executable: &Path, settings: Option<&Path>) -> io::Result<Vec<u16>> {
    let mut command = Vec::new();
    for path in [Some(executable), settings].into_iter().flatten() {
        if !command.is_empty() {
            command.push(u16::from(b' '));
        }
        command.push(u16::from(b'"'));
        command.extend(OsStr::new(path).encode_wide());
        command.push(u16::from(b'"'));
    }
    if command.len() > MAX_COMMAND {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the Windows login startup command exceeds 260 UTF-16 units",
        ));
    }
    command.push(0);
    Ok(command)
}

fn check(result: WIN32_ERROR) -> io::Result<()> {
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(result as i32))
    }
}

fn missing(result: WIN32_ERROR) -> bool {
    matches!(result, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)
}

fn read(key: *const u16) -> io::Result<Option<Vec<u16>>> {
    let mut data = [0u16; MAX_COMMAND + 1];
    let mut size = size_of_val(&data) as u32;
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key,
            ENTRY,
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if missing(result) {
        return Ok(None);
    }
    check(result)?;
    let len = (size as usize / size_of::<u16>()).saturating_sub(1);
    Ok(Some(data[..len].to_vec()))
}

fn write(key: *const u16, command: &[u16]) -> io::Result<()> {
    check(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key,
            ENTRY,
            REG_SZ,
            command.as_ptr().cast(),
            size_of_val(command) as u32,
        )
    })
}

fn remove(key: *const u16) -> io::Result<()> {
    let result = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key, ENTRY) };
    if missing(result) {
        Ok(())
    } else {
        check(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_command_quotes_absolute_paths_and_checks_run_limit() {
        let executable = Path::new(r"C:\Apps Portable\kikyo2.exe");
        let settings = Path::new(r"D:\Settings Folder\kikyo.ini");
        assert_eq!(
            String::from_utf16(&command_line(executable, Some(settings)).unwrap()).unwrap(),
            "\"C:\\Apps Portable\\kikyo2.exe\" \"D:\\Settings Folder\\kikyo.ini\"\0"
        );
        let long_path = format!(r"C:\{}\kikyo.ini", "a".repeat(260));
        assert!(command_line(executable, Some(Path::new(&long_path))).is_err());
    }

    #[test]
    fn registry_entry_can_be_replaced_and_removed_idempotently() {
        use windows_sys::Win32::System::Registry::RegDeleteKeyW;

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let key: Vec<u16> = format!("Software\\Kikyo2Test-{}-{now}\0", std::process::id())
            .encode_utf16()
            .collect();
        struct Cleanup(Vec<u16>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, self.0.as_ptr()) };
            }
        }
        let cleanup = Cleanup(key);
        let key = cleanup.0.as_ptr();
        assert_eq!(read(key).unwrap(), None);
        for executable in [r"C:\First\kikyo2.exe", r"D:\Second\kikyo2.exe"] {
            let command = command_line(Path::new(executable), None).unwrap();
            write(key, &command).unwrap();
            assert_eq!(
                read(key).unwrap().as_deref(),
                Some(&command[..command.len() - 1])
            );
        }
        remove(key).unwrap();
        remove(key).unwrap();
        assert_eq!(read(key).unwrap(), None);
    }
}
