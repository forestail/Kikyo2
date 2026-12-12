#[cfg(any(windows, target_os = "macos"))]
mod legacy_migration;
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
mod target_exclusion;
#[cfg(any(windows, target_os = "macos"))]
mod typing;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_exclusions;
#[cfg(windows)]
mod windows_startup;
#[cfg(windows)]
mod windows_tray;

#[cfg(any(windows, target_os = "macos"))]
fn main() -> std::process::ExitCode {
    let mut args = std::env::args_os().skip(1);
    let command = args.next();
    #[cfg(windows)]
    if command.as_deref() == Some(std::ffi::OsStr::new("--login-startup")) {
        return exit_status(windows_startup::run(&args.collect::<Vec<_>>()));
    }
    if command.as_deref() == Some(std::ffi::OsStr::new("--show-effective")) {
        let result = match (args.next(), args.next()) {
            (path, None) => show_effective(path.as_deref().map(std::path::Path::new)),
            _ => Err("usage: kikyo2 --show-effective [settings-file]".into()),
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

    let text = path
        .map(std::fs::read_to_string)
        .transpose()?
        .unwrap_or_default();
    let report = parse_selection(&text)?.read(path)?.inspect()?;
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
