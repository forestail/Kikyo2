// Keep AppKit menu tracking off the Event Tap / TIS main thread.
use std::{
    io::{BufRead, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};
use tao::{
    event::Event,
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::macos::{ActivationPolicy, EventLoopExtMacOS},
};
use tray_icon::{
    Icon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

pub enum Action {
    Toggle,
    Next,
    Reload,
    Exit,
}
pub struct Tray {
    pub commands: mpsc::Receiver<Action>,
    child: std::process::Child,
    requests: Option<mpsc::Sender<&'static str>>,
}
impl Tray {
    pub fn start(path: &std::path::Path, enabled: bool) -> std::io::Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg("--menu-bar")
            .arg(path)
            .arg(enabled.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        let (send, requests) = mpsc::channel::<&'static str>();
        std::thread::spawn(move || {
            for request in requests {
                if writeln!(input, "{request}").is_err() {
                    break;
                }
            }
        });
        let output = child.stdout.take().unwrap();
        let (tx, commands) = mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(output)
                .lines()
                .map_while(Result::ok)
            {
                let action = match line.as_str() {
                    "toggle" => Action::Toggle,
                    "next" => Action::Next,
                    "reload" => Action::Reload,
                    "exit" => break,
                    _ => continue,
                };
                if tx.send(action).is_err() {
                    return;
                }
            }
            let _ = tx.send(Action::Exit);
        });
        Ok(Self {
            commands,
            child,
            requests: Some(send),
        })
    }
}
impl Tray {
    pub fn set_enabled(&self, enabled: bool) {
        if let Some(requests) = &self.requests {
            let _ = requests.send(if enabled { "enabled" } else { "paused" });
        }
    }

    pub fn open_settings(&self) {
        if let Some(requests) = &self.requests {
            let _ = requests.send("settings");
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        drop(self.requests.take());
        let _ = self.child.wait();
    }
}
enum EventCommand {
    Menu(MenuEvent),
    Enabled(bool),
    Settings,
    Exit,
}

pub fn run(path: PathBuf, enabled: bool) -> Result<(), Box<dyn std::error::Error>> {
    let mut events = EventLoopBuilder::<EventCommand>::with_user_event().build();
    events.set_activation_policy(ActivationPolicy::Accessory);
    let end = events.create_proxy();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let action = match line.as_str() {
                "enabled" => EventCommand::Enabled(true),
                "paused" => EventCommand::Enabled(false),
                "settings" => EventCommand::Settings,
                _ => continue,
            };
            if end.send_event(action).is_err() {
                return;
            }
        }
        let _ = end.send_event(EventCommand::Exit);
    });
    let proxy = events.create_proxy();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(EventCommand::Menu(e));
    }));
    let item = |name: &str| MenuItem::new(name, true, None);
    let label = |on| {
        if on {
            "変換を一時停止"
        } else {
            "変換を再開"
        }
    };
    let settings = item("設定を開く…");
    let toggle = item(label(enabled));
    let next = item("次の配列へ");
    let reload = item("配列を再読み込み");
    let exit = item("Kikyo2 を終了");
    let menu = Menu::with_items(&[
        &settings,
        &PredefinedMenuItem::separator(),
        &toggle,
        &next,
        &reload,
        &PredefinedMenuItem::separator(),
        &exit,
    ])?;
    let img = image::imageops::thumbnail(&crate::settings::icon()?, 18, 18);
    let (w, h) = img.dimensions();
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_icon(Icon::from_rgba(img.into_raw(), w, h)?)
        .build()?;
    let mut panel = Some(crate::settings::Panel::new(path));
    let mut current_enabled = enabled;
    let request = crate::resident_instance::ResidentInstance::focus_request_path()?;
    let mut check = Instant::now();
    events.run(move |event, _, flow| {
        let _keep = &tray;
        let now = Instant::now();
        if now >= check {
            check = now + Duration::from_millis(250);
            if std::fs::remove_file(&request).is_ok()
                && let Some(panel) = &mut panel
                && let Err(error) = panel.open(current_enabled, || println!("toggle"))
            {
                eprintln!("{error}");
            }
        }
        *flow = ControlFlow::WaitUntil(check);
        if let Event::UserEvent(action) = event {
            match action {
                EventCommand::Menu(e) if e.id == *settings.id() => {
                    if let Some(p) = &mut panel
                        && let Err(err) = p.open(current_enabled, || println!("toggle"))
                    {
                        eprintln!("{err}")
                    }
                }
                EventCommand::Settings => {
                    if let Some(p) = &mut panel
                        && let Err(err) = p.open(current_enabled, || println!("toggle"))
                    {
                        eprintln!("{err}")
                    }
                }
                EventCommand::Enabled(next) => {
                    current_enabled = next;
                    toggle.set_text(label(next));
                    if let Some(p) = &mut panel {
                        p.set_enabled(next);
                    }
                }
                EventCommand::Menu(e) if e.id == *toggle.id() => println!("toggle"),
                EventCommand::Menu(e) if e.id == *next.id() => println!("next"),
                EventCommand::Menu(e) if e.id == *reload.id() => println!("reload"),
                _ => {
                    drop(panel.take());
                    *flow = ControlFlow::Exit
                }
            }
        }
    })
}
