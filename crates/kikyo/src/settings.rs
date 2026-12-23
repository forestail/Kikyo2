use base64::Engine;
use kikyo_core::legacy::PROFILE_SECTION;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command},
};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Icon, WindowBuilder},
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub(crate) fn create_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

pub fn default_path() -> Result<PathBuf> {
    #[cfg(windows)]
    let dir =
        PathBuf::from(std::env::var_os("APPDATA").ok_or("APPDATA unavailable")?).join("Kikyo2");
    #[cfg(target_os = "macos")]
    let dir = std::env::home_dir()
        .ok_or("home unavailable")?
        .join("Library/Application Support/Kikyo2");
    let path = dir.join("settings.ini");
    if path.try_exists()? {
        return Ok(path);
    }
    fs::create_dir_all(dir)?;
    match create_new(&path, b"") {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    Ok(path)
}

pub struct Panel {
    path: PathBuf,
    child: Option<Child>,
    layout_label: Option<std::sync::Arc<str>>,
}
impl Panel {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            child: None,
            layout_label: None,
        }
    }

    pub fn open(&mut self, enabled: bool, on_toggle: impl Fn() + Send + 'static) -> Result<()> {
        use std::io::{Read, Write};
        if let Some(child) = &mut self.child
            && child.try_wait()?.is_none()
        {
            if let Some(pipe) = child.stdin.as_mut() {
                pipe.write_all(&[b'F', if enabled { b'E' } else { b'P' }])?;
                pipe.flush()?;
            }
            return Ok(());
        }
        let mut cmd = Command::new(std::env::current_exe()?);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use std::process::Stdio;
            cmd.creation_flags(0x08000000).stderr(Stdio::null());
        }
        let mut child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .arg("--resident-settings")
            .arg(&self.path)
            .spawn()?;
        if let Some(pipe) = child.stdin.as_mut() {
            let _ = pipe.write_all(&[if enabled { b'E' } else { b'P' }]);
            if let Some(label) = &self.layout_label {
                let _ = writeln!(pipe, "L{}", json!(&**label));
            }
            let _ = pipe.flush();
        }
        if let Some(mut stdout) = child.stdout.take() {
            std::thread::spawn(move || {
                let mut byte = [0u8];
                while stdout.read_exact(&mut byte).is_ok() {
                    if byte[0] == b'T' {
                        on_toggle();
                    }
                }
            });
        }
        self.child = Some(child);
        Ok(())
    }

    pub fn set_layout_label(&mut self, label: std::sync::Arc<str>) {
        use std::io::Write;
        if self.layout_label.as_ref() == Some(&label) {
            return;
        }
        if let Some(child) = &mut self.child
            && let Some(pipe) = child.stdin.as_mut()
        {
            let _ = writeln!(pipe, "L{}", json!(&*label));
            let _ = pipe.flush();
        }
        self.layout_label = Some(label);
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        use std::io::Write;
        if let Some(child) = &mut self.child
            && child.try_wait().ok().flatten().is_none()
            && let Some(pipe) = child.stdin.as_mut()
        {
            let _ = pipe.write_all(&[if enabled { b'E' } else { b'P' }]);
            let _ = pipe.flush();
        }
    }
}
impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            drop(child.stdin.take());
            let _ = child.wait();
        }
    }
}
pub fn icon() -> Result<image::RgbaImage> {
    Ok(image::load_from_memory(include_bytes!("../assets/kikyo2.ico"))?.into_rgba8())
}
#[cfg(any(target_os = "macos", test))]
pub fn disabled_icon() -> Result<image::RgbaImage> {
    Ok(image::load_from_memory(include_bytes!("../assets/kikyo2-disabled.ico"))?.into_rgba8())
}
fn selection(text: &str) -> Result<crate::profile::Selection> {
    #[cfg(target_os = "macos")]
    use crate::macos::parse_selection;
    #[cfg(windows)]
    use crate::windows::parse_selection;
    parse_selection(text)
}

fn snapshot(path: &Path, text: &str) -> Result<crate::profile::Snapshot> {
    Ok(selection(text)?.read(Some(path))?)
}

fn is_kky(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("kky"))
}

struct DefinitionParts<'a> {
    table: String,
    source_lines: Vec<usize>,
    hidden: Vec<(usize, &'a str)>,
    profile_comments: Vec<&'a str>,
    options: serde_json::Map<String, Value>,
}

fn split_definition(definition: &str, kky: bool) -> DefinitionParts<'_> {
    let mut options = serde_json::Map::new();
    let mut table = String::new();
    let mut source_lines = Vec::new();
    let mut hidden = Vec::new();
    let mut profile_comments = Vec::new();
    let mut section = false;
    let mut visible_lines = 0;
    let mut in_profile = false;
    let mut lines = definition.split_inclusive('\n').enumerate().peekable();
    while let Some((index, line)) = lines.next() {
        let trimmed = line.trim();
        if kky
            && trimmed.is_empty()
            && lines
                .peek()
                .is_some_and(|(_, next)| next.trim() == PROFILE_SECTION)
        {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            section = true;
            in_profile = kky && trimmed == PROFILE_SECTION;
            if in_profile {
                continue;
            }
        }
        if in_profile {
            if trimmed.starts_with(';') {
                profile_comments.push(line);
            } else if let Some((key, value)) = trimmed.split_once('=') {
                options.insert(key.trim().into(), json!(value.trim()));
            }
        } else if section && !trimmed.starts_with(';') {
            table.push_str(line);
            source_lines.push(index + 1);
            visible_lines += 1;
        } else {
            hidden.push((visible_lines, line));
        }
    }
    DefinitionParts {
        table,
        source_lines,
        hidden,
        profile_comments,
        options,
    }
}

fn inspect(path: &Path, text: &str) -> Result<Value> {
    let selection = selection(text)?;
    if !selection.has_layout() {
        return Ok(json!({"unregistered":true}));
    }
    let mut snapshot = match selection.read(Some(path)) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            return Ok(
                json!({"definitionError":format!("定義ファイルを選び直してください。 {error}")}),
            );
        }
    };
    let mut report = snapshot.inspect_settings();
    let keymap_layout = snapshot.keyboard_map().ok().map(|map| {
        let matrix: Vec<Value> = map
            .matrix_entries()
            .into_iter()
            .map(|(pos, key, name)| {
                json!({
                    "row": pos.0,
                    "col": pos.1,
                    "code": key.0,
                    "name": name,
                })
            })
            .collect();
        let free: Vec<Value> = map
            .free_entries()
            .into_iter()
            .map(|(key, name)| {
                json!({
                    "code": key.0,
                    "name": name,
                })
            })
            .collect();
        json!({
            "name": map.name,
            "matrix": matrix,
            "free": free,
        })
    });
    let (path, bytes) = snapshot.definition();
    if report["layout"].is_null() {
        report["layout"] = json!({"path":path});
    }
    if let Some(layout) = keymap_layout {
        report["keymapLayout"] = layout;
    }
    let definition = match kikyo_core::legacy::decode(bytes) {
        Ok(definition) => definition,
        Err(error) => {
            report["definitionError"] = json!(format!("{}: {error}", path.display()));
            return Ok(report);
        }
    };
    let DefinitionParts {
        mut table,
        options,
        source_lines,
        ..
    } = split_definition(&definition, is_kky(path));
    let mut raw = false;
    if let Some((line, detail)) = report["definitionError"]
        .as_str()
        .and_then(|error| error.strip_prefix(&format!("{}: ", path.display())))
        .and_then(|error| {
            let (line, rest) = error.split_once(':')?;
            let (_, detail) = rest.split_once(": ")?;
            Some((line.parse::<usize>().ok()?, detail))
        })
    {
        let table_line = source_lines.iter().position(|&source| source == line);
        raw = table_line.is_none();
        report["definitionIssue"] = json!({
            "line": line,
            "editorLine": table_line.map(|index| index + 1).or(raw.then_some(line)),
            "text": definition.lines().nth(line.saturating_sub(1)),
            "message": detail,
        });
        if raw {
            table = definition.into_owned();
        }
    }
    let mut keys = report["keymapKeys"]
        .take()
        .as_array()
        .cloned()
        .unwrap_or_default();
    keys.extend(["extended1", "extended2", "extended3", "extended4"].map(Value::from));
    report["definition"] = json!({
        "table": table, "options": options, "kky": is_kky(path), "raw": raw,
        "keys": keys,
        "original": base64::engine::general_purpose::STANDARD.encode(bytes),
    });
    Ok(report)
}

fn requested_definition(request: &Value, original: &[u8], kky: bool) -> Result<String> {
    if request["raw"] == true {
        return Ok(request["table"]
            .as_str()
            .ok_or("定義ファイルの内容がありません")?
            .to_owned());
    }
    compose_definition(request, original, kky)
}

fn compose_definition(request: &Value, original: &[u8], kky: bool) -> Result<String> {
    let table = request["table"].as_str().ok_or("配列表がありません")?;
    let options = request["options"]
        .as_object()
        .ok_or("配列の設定値がありません")?;
    if table.lines().any(|line| line.trim() == PROFILE_SECTION) {
        return Err("同時打鍵・シフト・反復の設定は各入力欄で変更してください。".into());
    }
    let original = kikyo_core::legacy::decode(original)?;
    let DefinitionParts {
        hidden,
        profile_comments,
        ..
    } = split_definition(&original, kky);
    let mut hidden = hidden.into_iter().peekable();
    let mut output = String::new();
    let newline = if table.contains("\r\n") { "\r\n" } else { "\n" };
    for (index, line) in table.split_inclusive('\n').enumerate() {
        while let Some((_, comment)) = hidden.next_if(|(position, _)| *position == index) {
            output.push_str(comment);
            if !comment.ends_with('\n') {
                output.push_str(newline);
            }
        }
        output.push_str(line);
    }
    for (_, comment) in hidden {
        if !output.is_empty() && !output.ends_with('\n') {
            output.push_str(newline);
        }
        output.push_str(comment);
    }
    if !options.is_empty() || !profile_comments.is_empty() {
        if !output.is_empty() {
            if !output.ends_with('\n') {
                output.push_str(newline);
            }
            if !output
                .lines()
                .next_back()
                .is_some_and(|line| line.trim().is_empty())
            {
                output.push_str(newline);
            }
        }
        output.push_str(PROFILE_SECTION);
        output.push_str(newline);
        for comment in profile_comments {
            output.push_str(comment);
            if !comment.ends_with('\n') {
                output.push_str(newline);
            }
        }
        for (key, value) in options {
            let value = value.as_str().ok_or("設定値が文字列ではありません")?;
            if key.contains(['=', '\r', '\n']) || value.contains(['\r', '\n']) {
                return Err("設定名と値は1行で指定してください。".into());
            }
            output.push_str(&format!("{key}={value}{newline}"));
        }
    }
    Ok(output)
}

fn write_definition(path: &Path, settings: &str, request: &Value) -> Result<PathBuf> {
    let mut snapshot = snapshot(path, settings)?;
    let (target, bytes) = snapshot.definition();
    let target = target.to_owned();
    if request["definitionPath"].as_str().map(Path::new) != Some(target.as_path()) {
        return Err("選択中の定義ファイルが変わりました。再読み込みしてください。".into());
    }
    if !is_kky(&target) {
        return Err("定義を保存するには .kky として保存してください。".into());
    }
    let expected = base64::engine::general_purpose::STANDARD.decode(
        request["original"]
            .as_str()
            .ok_or("定義ファイルを再読み込みしてください。")?,
    )?;
    if *bytes != expected {
        return Err("定義ファイルが外部で変更されました。再読み込みしてください。".into());
    }
    let definition = requested_definition(request, &expected, true)?;
    *bytes = kikyo_core::legacy::encode_edit(&definition, &expected)
        .map_err(|_| "現在の文字コードで保存できません。.kky として別名保存してください。")?;
    snapshot.compile_definition()?;
    snapshot.compile()?;
    let (_, bytes) = snapshot.definition();
    crate::profile::save_file(&target, &expected, bytes)?;
    Ok(target)
}

fn duplicate_definition(mut source: crate::profile::Snapshot, request: &Value) -> Result<Vec<u8>> {
    let effective = source.inspect()?;
    let (path, bytes) = source.definition();
    let kky = is_kky(path);
    let decoded = kikyo_core::legacy::decode(bytes)?;
    let DefinitionParts { table, .. } = split_definition(&decoded, kky);
    let table = if let Some(draft) = request["table"].as_str() {
        let original = request["original"]
            .as_str()
            .ok_or("元の定義がありません。")?;
        if request["definitionPath"].as_str().map(Path::new) != Some(path.as_path())
            || base64::engine::general_purpose::STANDARD.decode(original)? != *bytes
        {
            return Err("定義ファイルが変更されました。再読み込みしてください。".into());
        }
        draft
    } else {
        &table
    };

    let mut options = serde_json::Map::new();
    let mut copy = |prefix: &str, values: &Value| -> Result<()> {
        for (key, value) in values.as_object().ok_or("配列の設定値がありません。")? {
            let value = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned);
            options.insert(format!("{prefix}.{key}"), json!(value));
        }
        Ok(())
    };
    copy("timing", &effective["timing"]["value"])?;
    for slot in ["left", "right", "ext1", "ext2"] {
        copy(&format!("thumb.{slot}"), &effective["thumb"][slot]["value"])?;
    }
    for key in ["continuous", "repeat_assigned", "repeat_unassigned"] {
        options.insert(
            format!("character.{key}"),
            json!(effective["character"][key]["value"].to_string()),
        );
    }
    let definition = compose_definition(&json!({"table": table, "options": options}), bytes, kky)?;
    *bytes = [b"\xef\xbb\xbf".as_slice(), definition.as_bytes()].concat();
    path.set_extension("kky");
    source.compile_definition()?;
    Ok(std::mem::take(source.definition().1))
}

#[cfg(windows)]
fn choose_file(
    parent: Option<&tao::window::Window>,
    save: bool,
    diagnostic_dir: Option<&Path>,
) -> Result<Option<PathBuf>> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use tao::platform::windows::WindowExtWindows;
    use windows_sys::Win32::UI::Controls::Dialogs::*;

    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<_>>();
    let diagnostic = diagnostic_dir.is_some();
    let initial_dir: Vec<_> = diagnostic_dir
        .map(|dir| dir.as_os_str().encode_wide().chain([0]).collect())
        .unwrap_or_default();
    let filter = wide(if diagnostic {
        "Kikyo2 診断レポート (JSON)\0*.json\0"
    } else if save {
        "Kikyo2 配列定義\0*.kky\0"
    } else {
        "配列ファイル\0*.kky;*.yab;*.bnz\0"
    });
    let title = wide(if diagnostic {
        "診断レポートを保存"
    } else if save {
        "配列定義を保存"
    } else {
        "配列定義を選択"
    });
    let extension = wide(if diagnostic { "json" } else { "kky" });
    let mut buffer = vec![0u16; 32768];
    if save {
        let default = wide(if diagnostic {
            "kikyo2-diagnostic.json"
        } else {
            "layout.kky"
        });
        buffer[..default.len()].copy_from_slice(&default);
    }
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: parent.map_or(std::ptr::null_mut(), |window| window.hwnd() as _),
        lpstrFilter: filter.as_ptr(),
        lpstrTitle: title.as_ptr(),
        lpstrInitialDir: if initial_dir.is_empty() {
            std::ptr::null()
        } else {
            initial_dir.as_ptr()
        },
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as u32,
        lpstrDefExt: if save {
            extension.as_ptr()
        } else {
            std::ptr::null()
        },
        Flags: OFN_EXPLORER
            | OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | if save {
                OFN_OVERWRITEPROMPT
            } else {
                OFN_FILEMUSTEXIST
            },
        ..Default::default()
    };
    let selected = unsafe {
        if save {
            GetSaveFileNameW(&mut dialog)
        } else {
            GetOpenFileNameW(&mut dialog)
        }
    };
    if selected != 0 {
        let end = buffer
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(buffer.len());
        return Ok(Some(std::ffi::OsString::from_wide(&buffer[..end]).into()));
    }
    let code = unsafe { CommDlgExtendedError() };
    if code == 0 {
        Ok(None)
    } else {
        Err(format!("ファイル選択ダイアログを開けませんでした（0x{code:04x}）。").into())
    }
}

#[cfg(target_os = "macos")]
fn choose_file(
    parent: Option<&tao::window::Window>,
    save: bool,
    diagnostic_dir: Option<&Path>,
) -> Result<Option<PathBuf>> {
    let dialog = rfd::FileDialog::new();
    let dialog = match parent {
        Some(window) => dialog.set_parent(window),
        None => dialog,
    };
    Ok(if let Some(dir) = diagnostic_dir {
        dialog
            .set_directory(dir)
            .set_title("診断レポートを保存")
            .add_filter("Kikyo2 診断レポート (JSON)", &["json"])
            .set_file_name("kikyo2-diagnostic.json")
            .save_file()
    } else if save {
        dialog
            .set_title("配列定義を保存")
            .add_filter("Kikyo2 配列定義", &["kky"])
            .set_file_name("layout.kky")
            .save_file()
    } else {
        dialog
            .set_title("配列定義を選択")
            .add_filter("配列ファイル", &["kky", "yab", "bnz"])
            .pick_file()
    })
}

#[cfg(windows)]
fn open_external_url(url: &str) -> Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = url.encode_utf16().chain([0]).collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (result as isize) <= 32 {
        return Err("URL を既定のブラウザーで開けませんでした。".into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn open_external_url(url: &str) -> Result<()> {
    Command::new("open").arg(url).spawn()?;
    Ok(())
}

fn handle(
    path: &Path,
    original: &mut String,
    message: &str,
    parent: Option<&tao::window::Window>,
) -> Result<Value> {
    let request: Value = serde_json::from_str(message)?;
    let op = request["op"].as_str().ok_or("missing operation")?;
    if op == "about" {
        return Ok(json!({"about": crate::about::info()}));
    }
    if op == "open-url" {
        let url = request["url"].as_str().ok_or("URL が指定されていません")?;
        if !crate::about::is_allowed_url(url) {
            return Err("許可されていない URL です。".into());
        }
        open_external_url(url)?;
        return Ok(json!({"openedUrl": url}));
    }
    if op == "diagnostic-save" {
        let mut report = crate::telemetry::diagnostic_report(path)?;
        report.notes = serde_json::from_value(request["notes"].clone())?;
        let Some(target) = choose_file(parent, true, path.parent())? else {
            return Ok(json!({"diagnosticSaved": null}));
        };
        let target = if target.extension().is_none() {
            target.with_extension("json")
        } else {
            target
        };
        let bytes = serde_json::to_vec_pretty(&report)?;
        if bytes.len() as u64 > crate::diagnostic::MAX_REPORT_BYTES {
            return Err("診断レポートが大きすぎます。短い手順で再現してください。".into());
        }
        match std::fs::read(&target) {
            Ok(original) => crate::profile::save_file(&target, &original, &bytes)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                create_new(&target, &bytes)?
            }
            Err(error) => return Err(error.into()),
        }
        return Ok(json!({"diagnosticSaved": target}));
    }
    if op.starts_with("statistics-") {
        return Ok(crate::telemetry::settings(path, op)?);
    }
    if matches!(op, "browse-add" | "browse-replace") {
        let file = choose_file(parent, false, None)?;
        return Ok(json!({"file":file,"add":op=="browse-add"}));
    }
    if matches!(
        op,
        "new-definition" | "save-definition-as" | "duplicate-definition"
    ) {
        let duplicate = op == "duplicate-definition";
        let bytes = if duplicate {
            let settings = request["text"].as_str().ok_or("設定ファイルがありません")?;
            duplicate_definition(snapshot(path, settings)?, &request)?
        } else {
            let definition = if op == "new-definition" {
                "; 新しい配列\n[ローマ字シフト無し]\n,,,,,,,,,,,,\n,,,,,,,,,,,\na,s,d,f,g,h,j,k,l,,,\n"
                    .to_owned()
            } else {
                let original = base64::engine::general_purpose::STANDARD.decode(
                    request["original"]
                        .as_str()
                        .ok_or("元の定義ファイルがありません")?,
                )?;
                requested_definition(&request, &original, request["sourceKky"] == true)?
            };
            [b"\xef\xbb\xbf".as_slice(), definition.as_bytes()].concat()
        };
        let Some(target) = choose_file(parent, true, None)? else {
            return Ok(json!({"file":null}));
        };
        let target = if target.extension().is_none() {
            target.with_extension("kky")
        } else {
            target
        };
        if !is_kky(&target) {
            return Err("拡張子には .kky を指定してください。".into());
        }
        if !duplicate {
            crate::profile::Snapshot::File {
                path: target.clone(),
                bytes: bytes.clone(),
            }
            .compile()?;
        }
        if let Err(error) = create_new(&target, &bytes) {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                return Err(
                    "同じ名前のファイルが存在します。別のファイル名で保存してください。".into(),
                );
            }
            return Err(error.into());
        }
        return Ok(json!({"file":target,"add":true,"duplicate":duplicate}));
    }
    if op == "write-definition" {
        let settings = request["text"].as_str().ok_or("設定ファイルがありません")?;
        write_definition(path, settings, &request)?;
        return Ok(json!({"report":inspect(path, settings)?,"definitionSaved":true}));
    }
    #[cfg(target_os = "macos")]
    use crate::macos::startup;
    #[cfg(windows)]
    use crate::windows_startup as startup;
    if matches!(op, "enable" | "disable") {
        let mut args = vec![op.into()];
        if op == "enable" {
            args.push(path.as_os_str().to_owned());
        }
        startup::run(&args)?;
        return Ok(json!({"startup":startup::registered()?}));
    }
    if op == "load" {
        let startup = startup::registered()?;
        *original = fs::read_to_string(path)?;
        return Ok(json!({"startup":startup,"text":original,"path":path,"windows":cfg!(windows)}));
    }
    if !matches!(op, "preview" | "save") {
        return Err(format!("unknown operation: {op}").into());
    }
    let text = request["text"].as_str().ok_or("missing settings")?;
    let report = inspect(path, text)?;
    if op == "save" {
        if let Some(error) = report["definitionError"].as_str() {
            return Err(error.to_owned().into());
        }
        crate::profile::save_selection(path, original, text).map_err(|e| {
            format!("保存できません。外部で変更された場合は再読込してください。 {e}")
        })?;
        *original = text.to_owned();
    }
    Ok(json!({"report":report,"saved":op=="save"}))
}

pub fn run(path: PathBuf, resident: bool) -> Result<()> {
    let events = EventLoopBuilder::<String>::with_user_event().build();
    let proxy = events.create_proxy();
    let capture_proxy = events.create_proxy();
    if resident {
        let control = events.create_proxy();
        std::thread::spawn(move || {
            use std::io::{BufRead, Read};
            let mut input = std::io::stdin().lock();
            let mut byte = [0u8];
            while input.read_exact(&mut byte).is_ok() {
                let event = match byte[0] {
                    b'F' => "focus",
                    b'E' => "resident-enabled",
                    b'P' => "resident-paused",
                    b'L' => {
                        let mut label = String::new();
                        if !matches!(input.read_line(&mut label), Ok(1..)) {
                            break;
                        }
                        if control
                            .send_event(format!("resident-layout {label}"))
                            .is_err()
                        {
                            return;
                        }
                        continue;
                    }
                    _ => continue,
                };
                if control.send_event(event.into()).is_err() {
                    return;
                }
            }
            let _ = control.send_event("exit".into());
        });
    }
    let img = icon()?;
    let (w, h) = img.dimensions();
    let window = WindowBuilder::new()
        .with_title("Kikyo2 設定")
        .with_window_icon(Some(Icon::from_rgba(img.into_raw(), w, h)?))
        // Fits the 650px keyboard grid, including the sidebar, padding, and scrollbars.
        .with_inner_size(LogicalSize::new(1064., 700.))
        .with_min_inner_size(LogicalSize::new(680., 500.))
        .build(&events)?;
    let mut original = String::new();
    let mut capturing = false;
    let mut resident_enabled: Option<bool> = None;
    let mut resident_layout: Option<String> = None;
    let webview_dir = default_path()
        .ok()
        .and_then(|p| p.parent().map(|dir| dir.join("WebView")))
        .unwrap_or_else(|| std::env::temp_dir().join("Kikyo2-WebView"));
    let mut context = wry::WebContext::new(Some(webview_dir));
    let initial_load = std::sync::atomic::AtomicBool::new(true);
    let view = wry::WebViewBuilder::new_with_web_context(&mut context)
        .with_html(
            include_str!("settings.html").replace(
                "ICON_DATA",
                &base64::engine::general_purpose::STANDARD
                    .encode(include_bytes!("../assets/kikyo2.ico")),
            ),
        )
        .with_navigation_handler(move |url| {
            url == "about:blank"
                || (url.starts_with("data:text/html")
                    && initial_load.swap(false, std::sync::atomic::Ordering::Relaxed))
        })
        .with_ipc_handler(move |msg| {
            let _ = proxy.send_event(msg.body().clone());
        })
        .build(&window)?;
    events.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if view.evaluate_script("typeof requestClose==='function'?requestClose():window.ipc.postMessage('exit')").is_err(){*flow=ControlFlow::Exit;}
            },
            Event::UserEvent(msg) if msg == "focus" => {
                window.set_minimized(false);
                window.set_focus();
            }
            Event::UserEvent(msg) if msg == "resident-enabled" || msg == "resident-paused" => {
                let enabled = msg == "resident-enabled";
                resident_enabled = Some(enabled);
                let response = json!({"residentEnabled": enabled});
                let _ = view.evaluate_script(&format!("receive({response})"));
            }
            Event::UserEvent(msg) if msg.starts_with("resident-layout ") => {
                if let Ok(label) = serde_json::from_str::<String>(&msg["resident-layout ".len()..]) {
                    let response = json!({"residentLayout": label});
                    resident_layout = Some(label);
                    let _ = view.evaluate_script(&format!("receive({response})"));
                }
            }
            Event::UserEvent(msg) if msg == "toggle-resident" => {
                if resident {
                    use std::io::Write;
                    let mut out = std::io::stdout().lock();
                    let _ = out.write_all(b"T");
                    let _ = out.flush();
                }
            }
            Event::UserEvent(msg) if msg == "exit" => *flow = ControlFlow::Exit,
            Event::UserEvent(msg) if msg == "capture-target" => {
                if !capturing {
                    capturing = true;
                    let proxy = capture_proxy.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(3));
                        let _ = proxy.send_event("capture-target-now".into());
                    });
                }
            }
            Event::UserEvent(msg) if msg == "capture-target-now" => {
                capturing = false;
                #[cfg(windows)]
                use crate::windows_exclusions::foreground_target;
                #[cfg(target_os = "macos")]
                use crate::macos::foreground_target;
                let response = match foreground_target() {
                    Some(target) => json!({"target":target}),
                    None => json!({"error":"対象を取得できません。別のアプリを前面にしてください。"}),
                };
                let _ = view.evaluate_script(&format!("receive({response})"));
            }
            Event::UserEvent(msg) => {
                let mut response = handle(&path, &mut original, &msg, Some(&window))
                    .unwrap_or_else(|e| json!({"error":e.to_string()}));
                if response.get("text").is_some()
                    && let Some(obj) = response.as_object_mut()
                {
                    obj.insert("residentEnabled".into(), json!(resident_enabled));
                    if let Some(label) = &resident_layout {
                        obj.insert("residentLayout".into(), json!(label));
                    }
                }
                let _ = view.evaluate_script(&format!("receive({response})"));
            }
            _ => (),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const DEFAULT: &str = "active-layout=shingeta\n[layout.shingeta]\nprofile=shingeta\n[layout.kana]\nprofile=shingeta-kana\n[layout.horizontal]\nprofile=naginata-horizontal\n[layout.vertical]\nprofile=naginata-vertical\n";

    #[test]
    fn bundled_registrations_and_icon_load() {
        let enabled = icon().unwrap();
        let disabled = disabled_icon().unwrap();
        assert!(enabled.width() >= 32);
        assert_eq!(enabled.dimensions(), disabled.dimensions());
        assert_ne!(enabled.as_raw(), disabled.as_raw());
        for id in ["shingeta", "kana", "horizontal", "vertical"] {
            let text =
                DEFAULT.replacen("active-layout=shingeta", &format!("active-layout={id}"), 1);
            let report = inspect(Path::new("settings.ini"), &text).unwrap();
            assert_eq!(report["registration"], id);
            assert_eq!(report["keymapLayout"]["name"], "JIS106/109");
            assert!(
                report["keymapLayout"]["matrix"]
                    .as_array()
                    .is_some_and(|items| items.len() >= 48)
            );
        }
    }
    #[test]
    fn definition_write_preserves_utf16_and_rejects_conflicts_and_invalid_tables() {
        let dir = std::env::temp_dir().join(format!(
            "kikyo-definition-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("settings.ini");
        let target = dir.join("edit.kky");
        let settings = "layout=edit.kky\n";
        let table = "[ローマ字シフト無し]\r\na,b,c\r\n";
        let source =
            "; 配列\r\n配列の情報\r\n\r\n[ローマ字シフト無し]\r\n; 配列表の説明\r\na,b,c\r\n";
        let bytes = kikyo_core::legacy::encode_edit(source, &[0xff, 0xfe]).unwrap();
        fs::write(&target, &bytes).unwrap();
        let read = inspect(&path, settings).unwrap();
        assert_eq!(read["definition"]["table"], table);
        let mut request = json!({
            "table": table.replace("a,b,c", "d,b,c"),
            "definitionPath": read["layout"]["path"],
            "original": read["definition"]["original"],
            "options": {"character.continuous": "true"}
        });
        write_definition(&path, settings, &request).unwrap();
        let revised = fs::read(&target).unwrap();
        assert_eq!(&revised[..2], &[0xff, 0xfe]);
        let read = inspect(&path, settings).unwrap();
        assert_eq!(read["definition"]["table"], request["table"]);
        let saved = kikyo_core::legacy::decode(&revised).unwrap();
        assert_eq!(
            saved,
            format!(
                "{}\r\n[桔梗設定]\r\ncharacter.continuous=true\r\n",
                source.replace("a,b,c", "d,b,c")
            )
        );
        assert_eq!(read["definition"]["options"], request["options"]);
        assert_eq!(compose_definition(&request, &revised, true).unwrap(), saved);
        assert_eq!(read["character"]["continuous"]["source"]["kind"], "layout");
        assert!(write_definition(&path, settings, &request).is_err());
        request["original"] = read["definition"]["original"].clone();
        request["table"] = json!("[存在しない面]\n");
        assert!(write_definition(&path, settings, &request).is_err());
        assert_eq!(fs::read(&target).unwrap(), revised);
        fs::remove_file(target).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn duplicate_embeds_current_settings_and_keeps_the_source() {
        let dir = std::env::temp_dir().join(format!(
            "kikyo-duplicate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let settings_path = dir.join("settings.ini");
        let source_path = dir.join("元の配列.kky");
        let copy_path = dir.join("練習用.kky");
        let source = "; 配列の説明\r\n[ローマ字シフト無し]\r\na\r\n[ローマ字左親指シフト]\r\nb\r\n\r\n[桔梗設定]\r\n; 設定の説明\r\ntiming.mode=lead\r\ntiming.lead_max_percent=50\r\n";
        let original = kikyo_core::legacy::encode_edit(source, &[0xff, 0xfe]).unwrap();
        create_new(&source_path, &original).unwrap();
        let settings = "active-layout=source\n[layout.source]\nlayout=元の配列.kky\noverride.timing.mode=overlap\noverride.timing.overlap_min_percent=72\noverride.character.continuous=true\noverride.character.repeat_assigned=false\noverride.thumb.left.key=space\noverride.thumb.left.mode=continuous\noverride.thumb.left.tap=space\noverride.thumb.left.repeat=true\n";
        let current = inspect(&settings_path, settings).unwrap();
        let mut request = json!({
            "table": current["definition"]["table"].as_str().unwrap().replace("\r\na\r\n", "\r\nc\r\n"),
            "original": current["definition"]["original"],
            "definitionPath": current["layout"]["path"],
        });
        let bytes =
            duplicate_definition(snapshot(&settings_path, settings).unwrap(), &request).unwrap();
        assert!(create_new(&source_path, &bytes).is_err());
        create_new(&copy_path, &bytes).unwrap();
        assert!(create_new(&copy_path, &original).is_err());
        assert_eq!(fs::read(&source_path).unwrap(), original);
        assert_eq!(fs::read(&copy_path).unwrap(), bytes);
        let copy = inspect(&settings_path, "layout=練習用.kky\n").unwrap();
        for (group, field) in [
            ("character", "continuous"),
            ("character", "repeat_assigned"),
            ("character", "repeat_unassigned"),
            ("thumb", "left"),
            ("thumb", "right"),
        ] {
            assert_eq!(copy[group][field]["value"], current[group][field]["value"]);
        }
        assert_eq!(copy["timing"]["value"], current["timing"]["value"]);
        assert_eq!(copy["timing"]["source"]["kind"], "layout");
        assert_eq!(copy["definition"]["table"], request["table"]);
        let decoded = kikyo_core::legacy::decode(&bytes).unwrap();
        assert!(decoded.contains("; 配列の説明\r\n"));
        assert!(decoded.contains("; 設定の説明\r\n"));
        request["original"] = json!("c3RhbGU=");
        assert!(
            duplicate_definition(snapshot(&settings_path, settings).unwrap(), &request).is_err()
        );

        let legacy = crate::profile::Snapshot::File {
            path: dir.join("old.yab"),
            bytes: "[ローマ字シフト無し]\na\n".as_bytes().to_vec(),
        };
        let converted = duplicate_definition(legacy, &Value::Null).unwrap();
        assert!(
            kikyo_core::legacy::decode(&converted)
                .unwrap()
                .contains(PROFILE_SECTION)
        );
        fs::remove_file(source_path).unwrap();
        fs::remove_file(copy_path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn invalid_thumb_registration_preserves_controls_and_can_be_repaired() {
        let dir = std::env::temp_dir().join(format!("kikyo-thumb-repair-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let layout = dir.join("custom.kky");
        let config = dir.join("settings.ini");
        fs::write(&layout, "[ローマ字シフト無し]\na\n[拡張親指シフト1]\n,b\n").unwrap();
        let invalid = "active-layout=custom\n[layout.custom]\nlayout=custom.kky\noverride.thumb.ext1.key=extended1\noverride.thumb.ext1.mode=continuous\n";
        let mut original = invalid.to_owned();
        fs::write(&config, invalid).unwrap();
        let preview = |text: &str| json!({"op":"preview","text":text}).to_string();
        let result = handle(&config, &mut original, &preview(invalid), None).unwrap();
        let report = &result["report"];
        assert_eq!(report["thumbErrors"]["ext1"]["field"], "key");
        assert!(
            report["thumbErrors"]["ext1"]["message"]
                .as_str()
                .unwrap()
                .contains("no physical function-key source")
        );
        assert_eq!(report["thumb"]["ext1"]["value"]["key"], "extended1");
        assert_eq!(report["thumbPlanes"], json!(["ext1"]));
        assert!(!report["timingBase"].is_null());
        assert!(
            report["definition"]["keys"]
                .as_array()
                .unwrap()
                .contains(&json!("space"))
        );

        let fixed = invalid.replace("key=extended1", "key=space");
        let result = handle(&config, &mut original, &preview(&fixed), None).unwrap();
        assert!(result["report"]["definitionError"].is_null());
        assert_eq!(result["report"]["thumb"]["ext1"]["value"]["key"], "space");
        let save = json!({"op":"save","text":fixed}).to_string();
        assert_eq!(
            handle(&config, &mut original, &save, None).unwrap()["saved"],
            true
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), fixed);
        fs::remove_file(layout).unwrap();
        fs::remove_file(config).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn definition_errors_point_to_editable_source_lines() {
        let dir = std::env::temp_dir().join(format!("kikyo-source-repair-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let layout = dir.join("custom.kky");
        let config = dir.join("settings.ini");
        let invalid_cell = "; title\n[ローマ字シフト無し]\n; comment\n\"a\n";
        fs::write(&layout, invalid_cell).unwrap();
        let report = inspect(&config, "layout=custom.kky\n").unwrap();
        assert_eq!(report["definitionIssue"]["line"], 4);
        assert_eq!(report["definitionIssue"]["editorLine"], 2);
        assert_eq!(report["definitionIssue"]["text"], "\"a");
        assert_eq!(report["definition"]["raw"], false);

        let invalid_option = "[ローマ字シフト無し]\na\n\n[桔梗設定]\ncharacter.continuous=bad\n";
        fs::write(&layout, invalid_option).unwrap();
        let settings = "layout=custom.kky\n";
        let report = inspect(&config, settings).unwrap();
        assert_eq!(report["definitionIssue"]["editorLine"], 5);
        assert_eq!(report["definition"]["raw"], true);
        assert_eq!(report["definition"]["table"], invalid_option);
        let request = json!({
            "definitionPath": report["layout"]["path"],
            "original": report["definition"]["original"],
            "raw": true,
            "table": invalid_option.replace("=bad", "=true"),
        });
        write_definition(&config, settings, &request).unwrap();
        let repaired = inspect(&config, settings).unwrap();
        assert!(repaired["definitionError"].is_null());
        assert_eq!(repaired["character"]["continuous"]["value"], true);
        fs::remove_file(layout).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn about_handler_returns_metadata_and_rejects_unlisted_urls() {
        let mut original = String::new();
        let response = handle(
            Path::new("settings.ini"),
            &mut original,
            r#"{"op":"about"}"#,
            None,
        )
        .unwrap();
        assert_eq!(response["about"]["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(response["about"]["license"], "MIT");
        assert_eq!(response["about"]["author"], "forestailjp@gmail.com");
        assert!(
            response["about"]["libraries"]
                .as_array()
                .is_some_and(|items| !items.is_empty())
        );
        assert!(
            response["about"]["notices"]
                .as_array()
                .is_some_and(|items| !items.is_empty())
        );
        assert!(
            handle(
                Path::new("settings.ini"),
                &mut original,
                r#"{"op":"open-url","url":"https://example.com"}"#,
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn preview_reset_and_conflict_do_not_overwrite_settings() {
        let dir = std::env::temp_dir().join(format!(
            "kikyo-ui-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("settings.ini");
        fs::write(&path, DEFAULT).unwrap();
        let mut original = String::new();
        handle(&path, &mut original, r#"{"op":"load"}"#, None).unwrap();
        let change = DEFAULT.replace(
            "profile=shingeta\n",
            "profile=shingeta\ndisplay-name=普段用 = 新下駄\noverride.character.continuous=true\n",
        );
        let mut request = |op: &str, text: &str| {
            handle(
                &path,
                &mut original,
                &json!({"op":op,"text":text}).to_string(),
                None,
            )
        };
        let baseline =
            request("preview", DEFAULT).unwrap()["report"]["character"]["continuous"].clone();
        let preview = request("preview", &change).unwrap();
        let continuous = &preview["report"]["character"]["continuous"];
        assert_eq!(continuous["value"], true);
        assert_eq!(continuous["source"]["kind"], "registration");
        assert!(request("save", "active-layout=missing").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), DEFAULT);
        request("save", &change).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), change);
        assert_eq!(
            request("save", DEFAULT).unwrap()["report"]["character"]["continuous"],
            baseline
        );
        fs::write(&path, "# external").unwrap();
        assert!(request("save", &change).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "# external");
        fs::remove_file(&path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
