#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, target_os = "macos"))]
mod about;
#[cfg(any(windows, target_os = "macos"))]
mod diagnostic;
#[cfg(any(windows, target_os = "macos"))]
mod layout_help;
#[cfg(any(windows, target_os = "macos"))]
mod legacy_migration;
#[cfg(any(windows, target_os = "macos"))]
mod legacy_startup;
#[cfg(all(test, not(target_os = "macos")))]
#[path = "macos/keys.rs"]
mod mac_key_tests;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(windows, target_os = "macos"))]
mod profile;
#[cfg(any(windows, target_os = "macos"))]
mod resident_instance;
#[cfg(any(windows, target_os = "macos"))]
mod settings;
#[cfg(any(windows, target_os = "macos"))]
mod shortcuts;
#[cfg(any(windows, target_os = "macos"))]
mod target_exclusion;
#[cfg(any(windows, target_os = "macos"))]
mod telemetry;
#[cfg(any(windows, target_os = "macos"))]
mod typing;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_exclusions;
#[cfg(windows)]
mod windows_ime_indicator;
#[cfg(windows)]
mod windows_startup;
#[cfg(windows)]
mod windows_tray;

#[cfg(any(windows, target_os = "macos"))]
fn main() -> std::process::ExitCode {
    let mut args = std::env::args_os().skip(1);
    let command = args.next();
    let resident = command.as_deref() == Some(std::ffi::OsStr::new("--resident-settings"));
    #[cfg(windows)]
    if !resident {
        // Reuse an existing terminal for command output and Ctrl+C.
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("--version")) {
        println!("Kikyo2 {}", env!("CARGO_PKG_VERSION"));
        return std::process::ExitCode::SUCCESS;
    }
    if resident || command.as_deref() == Some(std::ffi::OsStr::new("--settings")) {
        if !resident && let Err(error) = legacy_startup::check() {
            return exit_status(Err(error.into()));
        }
        let result = args
            .next()
            .map(|p| Ok(p.into()))
            .unwrap_or_else(settings::default_path)
            .and_then(|path| settings::run(path, resident));
        #[cfg(windows)]
        if let Err(error) = &result {
            use windows_sys::{Win32::UI::WindowsAndMessaging::*, w};
            let message:Vec<_>=format!("設定画面を開けません。WebView2 Runtime と設定ファイルを確認してください。\n{error}\0").encode_utf16().collect();
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    message.as_ptr(),
                    w!("Kikyo2"),
                    MB_ICONERROR,
                );
            }
        }
        return exit_status(result);
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("--login-startup")) {
        #[cfg(target_os = "macos")]
        use macos::startup;
        #[cfg(windows)]
        use windows_startup as startup;
        return exit_status(startup::run(&args.collect::<Vec<_>>()));
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("--replay-diagnostic")) {
        let result = match (args.next(), args.next()) {
            (Some(path), None) => diagnostic::run(std::path::Path::new(&path)),
            _ => Err("usage: kikyo2 --replay-diagnostic <report.json>".into()),
        };
        return exit_status(result);
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("--show-effective")) {
        let result = match (args.next(), args.next()) {
            (path, None) => show_effective(path.as_deref().map(std::path::Path::new)),
            _ => Err("usage: kikyo2 --show-effective [settings-file]".into()),
        };
        return exit_status(result);
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("--migrate-statistics")) {
        let result = match (args.next(), args.next(), args.next(), args.next()) {
            (Some(input), Some(config), map, None) => telemetry::import(
                std::path::Path::new(&input),
                std::path::Path::new(&config),
                map.as_deref().and_then(std::ffi::OsStr::to_str).unwrap_or("jis106"),
            ).map_err(Into::into),
            _ => Err("usage: kikyo2 --migrate-statistics <analytics.json> <settings.ini> [jis106|us101|ax|map-file]".into()),
        };
        return exit_status(result);
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("--migrate-legacy")) {
        let result = match (args.next(), args.next(), args.next()) {
            (Some(input), Some(output), None) => {
                legacy_migration::run(std::path::Path::new(&input), std::path::Path::new(&output))
            }
            _ => Err("usage: kikyo2 --migrate-legacy <settings.json> <new-settings.ini>".into()),
        };
        return exit_status(result);
    }
    #[cfg(windows)]
    let result = windows::run();
    #[cfg(target_os = "macos")]
    let result = macos::run();
    exit_status(result)
}

#[cfg(any(windows, target_os = "macos"))]
fn show_effective(path: Option<&std::path::Path>) -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(target_os = "macos")]
    use macos::parse_selection;
    use std::io::Write;
    #[cfg(windows)]
    use windows::parse_selection;

    let path = match path {
        Some(path) => path.to_owned(),
        None => settings::default_path()?,
    };
    let text = std::fs::read_to_string(&path)?;
    let selection = parse_selection(&text)?;
    let report = if selection.has_layout() {
        selection.read(Some(&path))?.inspect()?
    } else {
        serde_json::json!({"unregistered": true})
    };
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, &report)?;
    writeln!(stdout)?;
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
fn exit_status(result: Result<(), Box<dyn std::error::Error>>) -> std::process::ExitCode {
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Kikyo2: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() -> std::process::ExitCode {
    eprintln!("Kikyo2 supports Windows and macOS.");
    std::process::ExitCode::FAILURE
}
