use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const LABEL: &str = "app.kikyo2.input.login";

fn agent_path() -> io::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|value| Path::new(value).is_absolute())
        .ok_or_else(|| io::Error::other("HOME must be an absolute directory"))?;
    Ok(PathBuf::from(home)
        .join("Library/LaunchAgents")
        .join(format!("{LABEL}.plist")))
}

pub(crate) fn registered() -> io::Result<bool> {
    agent_path()?.try_exists()
}

fn launch_agent(executable: &Path, settings: &Path) -> io::Result<String> {
    let escape = |path: &Path| {
        path.to_str()
            .filter(|path| !path.chars().any(char::is_control))
            .map(|path| {
                path.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
            })
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "path must be printable UTF-8")
            })
    };
    let executable = escape(executable)?;
    let settings = escape(settings)?;
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key><array><string>{executable}</string><string>{settings}</string></array>
  <key>LimitLoadToSessionType</key><string>Aqua</string>
  <key>RunAtLoad</key><true/>
</dict>
</plist>
"#
    ))
}

pub(crate) fn run(args: &[OsString]) -> Result<(), Box<dyn std::error::Error>> {
    let action = args.first().and_then(|arg| arg.to_str());
    let options = &args[args.len().min(1)..];
    let path = agent_path()?;
    match (action, options) {
        (Some("status"), []) => {
            if registered()? {
                println!("registered: {}", path.display());
            } else {
                println!("not registered");
            }
        }
        (Some("disable"), []) => match fs::remove_file(&path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error.into()),
        },
        (Some("enable"), options) if options.len() <= 1 => {
            let settings = match options.first() {
                Some(path) => Path::new(path).canonicalize()?,
                None => crate::settings::default_path()?.canonicalize()?,
            };
            super::parse_selection(&fs::read_to_string(&settings)?)?
                .read(Some(&settings))?
                .compile()?;
            let executable = std::env::current_exe()?.canonicalize()?;
            let plist = launch_agent(&executable, &settings)?;
            fs::create_dir_all(path.parent().expect("LaunchAgents path has a parent"))?;
            match fs::read(&path) {
                Ok(original) => crate::profile::save_file(&path, &original, plist.as_bytes())?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    crate::settings::create_new(&path, plist.as_bytes())?
                }
                Err(error) => return Err(error.into()),
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
            }
        }
        _ => return Err("usage: kikyo2 --login-startup status|disable or --login-startup enable [settings-file]".into()),
    }
    Ok(())
}
