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
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

use crate::profile::{RegisteredLayout, tray_layouts, valid_id};

pub enum Action {
    Toggle,
    Select(String),
    Reload,
    Exit,
}
pub struct Tray {
    pub commands: mpsc::Receiver<Action>,
    child: std::process::Child,
    requests: Option<mpsc::Sender<String>>,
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
        let (send, requests) = mpsc::channel::<String>();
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
                    _ if line.strip_prefix("select ").is_some_and(valid_id) => {
                        Action::Select(line["select ".len()..].to_owned())
                    }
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
            let _ = requests.send(if enabled { "enabled" } else { "paused" }.into());
        }
    }

    pub fn set_layout_label(&self, label: &str) {
        if let Some(requests) = &self.requests {
            let _ = requests.send(format!("layout {}", serde_json::json!(label)));
        }
    }

    pub fn open_settings(&self) {
        if let Some(requests) = &self.requests {
            let _ = requests.send("settings".into());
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
    Layout(String),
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
                _ if line.starts_with("layout ") => {
                    let Ok(label) = serde_json::from_str(&line["layout ".len()..]) else {
                        continue;
                    };
                    EventCommand::Layout(label)
                }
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
    let reload = item("配列を再読み込み");
    let exit = item("Kikyo2 を終了");
    let menu = Menu::with_items(&[
        &settings,
        &PredefinedMenuItem::separator(),
        &toggle,
        &reload,
        &PredefinedMenuItem::separator(),
        &exit,
    ])?;
    let tooltip = |on| {
        if on {
            "Kikyo2"
        } else {
            "Kikyo2 ・ 一時停止中"
        }
    };
    let load_icon = |img: image::RgbaImage| -> Result<Icon, Box<dyn std::error::Error>> {
        let img = image::imageops::thumbnail(&img, 18, 18);
        let (w, h) = img.dimensions();
        Ok(Icon::from_rgba(img.into_raw(), w, h)?)
    };
    let enabled_icon = load_icon(crate::settings::icon()?)?;
    let disabled_icon = load_icon(crate::settings::disabled_icon()?)?;
    let status_icon = move |on| {
        if on {
            enabled_icon.clone()
        } else {
            disabled_icon.clone()
        }
    };
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu.clone()))
        .with_icon(status_icon(enabled))
        .with_tooltip(tooltip(enabled))
        .build()?;
    let mut panel = Some(crate::settings::Panel::new(path.clone()));
    let mut current_enabled = enabled;
    let request = crate::resident_instance::ResidentInstance::focus_request_path()?;
    let mut check = Instant::now();
    let before_layouts = PredefinedMenuItem::separator();
    let after_layouts = PredefinedMenuItem::separator();
    let mut layouts = Vec::<(RegisteredLayout, CheckMenuItem)>::new();
    events.run(move |event, _, flow| {
        let _keep = &tray;
        let now = Instant::now();
        if now >= check {
            check = now + Duration::from_millis(250);
            let registered = tray_layouts(&path);
            if !layouts.iter().map(|(layout, _)| layout).eq(&registered) {
                if !layouts.is_empty() {
                    for separator in [&before_layouts, &after_layouts] {
                        if let Err(error) = menu.remove(separator) {
                            eprintln!("Kikyo2 layout menu: {error}");
                        }
                    }
                }
                for (_, entry) in layouts.drain(..) {
                    if let Err(error) = menu.remove(&entry) {
                        eprintln!("Kikyo2 layout menu: {error}");
                    }
                }
                for (index, layout) in registered.into_iter().enumerate() {
                    let entry = CheckMenuItem::new(
                        layout.label.replace('&', "&&"),
                        true,
                        layout.active,
                        None,
                    );
                    match menu.insert(&entry, 3 + index) {
                        Ok(()) => layouts.push((layout, entry)),
                        Err(error) => {
                            eprintln!("Kikyo2 layout menu: {error}");
                            break;
                        }
                    }
                }
                if !layouts.is_empty() {
                    for (separator, index) in
                        [(&after_layouts, 3 + layouts.len()), (&before_layouts, 3)]
                    {
                        if let Err(error) = menu.insert(separator, index) {
                            eprintln!("Kikyo2 layout menu: {error}");
                        }
                    }
                }
            }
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
                EventCommand::Layout(label) => {
                    if let Some(panel) = &mut panel {
                        panel.set_layout_label(label.into());
                    }
                }
                EventCommand::Enabled(next) => {
                    current_enabled = next;
                    toggle.set_text(label(next));
                    if let Err(error) = tray.set_icon(Some(status_icon(next))) {
                        eprintln!("Kikyo2 tray icon: {error}");
                    }
                    if let Err(error) = tray.set_tooltip(Some(tooltip(next))) {
                        eprintln!("Kikyo2 tray tooltip: {error}");
                    }
                    if let Some(p) = &mut panel {
                        p.set_enabled(next);
                    }
                }
                EventCommand::Menu(e) if e.id == *toggle.id() => println!("toggle"),
                EventCommand::Menu(e) if e.id == *reload.id() => println!("reload"),
                EventCommand::Menu(e) if e.id != *exit.id() => {
                    if let Some((layout, entry)) =
                        layouts.iter().find(|(_, entry)| e.id == *entry.id())
                    {
                        entry.set_checked(layout.active);
                        println!("select {}", layout.id);
                    }
                }
                EventCommand::Menu(_) | EventCommand::Exit => {
                    drop(panel.take());
                    *flow = ControlFlow::Exit
                }
            }
        }
    })
}
