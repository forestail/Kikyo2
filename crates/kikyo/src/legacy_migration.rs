use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::profile::{Selection, valid_id};
use crate::target_exclusion::TargetExclusion;

struct Migration {
    ini: String,
    notes: Vec<String>,
}

struct Entry {
    old_id: Option<String>,
    id: String,
    path: PathBuf,
    label: Option<String>,
    order: u64,
}

pub(crate) fn run(input: &Path, output: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let input = std::path::absolute(input)?;
    let output = std::path::absolute(output)?;
    let raw = fs::read(&input).map_err(|error| format!("{}: {error}", input.display()))?;
    let raw = raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&raw);
    let migration = convert(raw, input.parent().unwrap_or(Path::new(".")))
        .map_err(|error| format!("{}: {error}", input.display()))?;
    let (selection, _) = Selection::settings(&migration.ini)?;
    selection
        .read(Some(&output))?
        .compile()
        .map_err(|error| format!("cannot migrate the active layout: {error}"))?;
    write_new(&output, migration.ini.as_bytes())?;
    println!("Created {}", output.display());
    for note in &migration.notes {
        eprintln!("Kikyo2 migration: {note}");
    }
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(format!("{}: {error}", path.display()).into());
    }
    Ok(())
}

fn convert(bytes: &[u8], parent: &Path) -> Result<Migration, String> {
    let json: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let root = json
        .as_object()
        .ok_or("settings.json must contain an object")?;
    let mut notes = Vec::new();
    let mut entries = read_entries(root, parent, &mut notes)?;
    entries.sort_by_key(|entry| entry.order);

    let requested = root.get("active_layout_id").and_then(Value::as_str);
    let selected = requested.and_then(|id| {
        entries
            .iter()
            .find(|entry| entry.old_id.as_deref() == Some(id))
    });
    if requested.is_some() && selected.is_none() && !entries.is_empty() {
        notes.push(
            "active_layout_id was missing from the registrations; selected the first entry".into(),
        );
    }
    let mut ini = String::from("# Migrated from Kikyo settings.json\n");
    let mut enabled = read_bool(root, "enabled", !root.contains_key("enabled"), &mut notes);
    if let Some(keyboard) = root.get("keyboard_type") {
        match keyboard.as_str().map(str::to_ascii_lowercase).as_deref() {
            Some("jis106") => (),
            Some(map @ ("us101" | "ax")) => writeln!(ini, "keymap={map}").unwrap(),
            _ => {
                enabled = false;
                notes.push(format!(
                    "keyboard_type={keyboard} needs a compatible physical map; conversion starts disabled"
                ));
            }
        }
    }
    if let Some(active) = selected.or_else(|| entries.first()) {
        writeln!(ini, "active-layout={}", active.id).unwrap();
        writeln!(ini, "enabled={enabled}").unwrap();
    } else {
        ini.push_str("enabled=false\n");
        notes.push("No valid layout registration; conversion starts disabled".into());
    }
    let empty = Map::new();
    let profile = match root.get("profile") {
        None | Some(Value::Null) => &empty,
        Some(value) => value
            .as_object()
            .ok_or("profile must be an object or null")?,
    };
    append_common(profile, &mut ini, &mut notes);
    append_exclusions(root.get("excluded_targets"), &mut ini, &mut notes);

    for key in root.keys().filter(|key| {
        !matches!(
            key.as_str(),
            "layout_entries"
                | "last_layout_path"
                | "active_layout_id"
                | "profile"
                | "enabled"
                | "keyboard_type"
                | "excluded_targets"
        )
    }) {
        notes.push(format!("{key} remains in the original settings"));
    }
    for entry in entries {
        writeln!(ini, "\n[layout.{}]", entry.id).unwrap();
        if let Some(label) = entry.label {
            writeln!(ini, "display-name={}", label.replace(['\r', '\n'], " ")).unwrap();
        }
        if !entry.path.is_file() {
            notes.push(format!(
                "layout {} could not be found at {}",
                entry.id,
                entry.path.display()
            ));
        }
        writeln!(ini, "layout={}", entry.path.display()).unwrap();
    }
    for note in &notes {
        writeln!(ini, "# Migration note {}", note.replace(['\r', '\n'], " ")).unwrap();
    }
    Ok(Migration { ini, notes })
}

fn append_exclusions(value: Option<&Value>, ini: &mut String, notes: &mut Vec<String>) {
    let Some(value) = value else { return };
    let Some(entries) = value.as_array() else {
        notes.push("excluded_targets must be an array; omitted exclusions".into());
        return;
    };
    let platform = if cfg!(windows) { "Windows" } else { "Macos" };
    for (index, entry) in entries.iter().enumerate() {
        match convert_exclusion(entry, platform) {
            Ok(rule) => writeln!(
                ini,
                "exclude-target={}",
                serde_json::to_string(&rule).unwrap()
            )
            .unwrap(),
            Err(reason) => notes.push(format!(
                "excluded_targets[{}]: {reason}; omitted this rule",
                index + 1
            )),
        }
    }
}

fn convert_exclusion(value: &Value, platform: &str) -> Result<TargetExclusion, String> {
    let entry = value.as_object().ok_or("expected an exclusion object")?;
    match entry.get("enabled") {
        Some(Value::Bool(false)) => return Err("disabled in Kikyo".into()),
        None | Some(Value::Bool(true)) => {}
        _ => return Err("enabled must be a boolean".into()),
    }
    let field = |key| match entry.get(key) {
        Some(value) => value
            .as_str()
            .map(str::trim)
            .ok_or_else(|| format!("{key} must be a string")),
        None => Ok(""),
    };
    let old_platform = entry.get("platform").map_or(Some("Windows"), Value::as_str);
    if old_platform != Some(platform) {
        return Err(format!(
            "platform does not match the migration target ({platform})"
        ));
    }
    let app_id = field("app_id")?;
    let path = field("executable_path")?;
    let process = field("process_name")?;
    let app = match platform {
        "Windows" if app_id.is_empty() && path.is_empty() && !process.contains(['/', '\\']) => {
            process
        }
        "Windows" if app_id.is_empty() && path.contains(['/', '\\']) => path,
        "Windows" => return Err("unsupported Windows application identity".into()),
        _ => app_id,
    };
    if app.is_empty() {
        return Err("no supported application identity".into());
    }
    let (class, title) = match entry
        .get("scope")
        .map_or(Some("Application"), Value::as_str)
    {
        Some("Application") => ("", ""),
        Some("Window") => {
            let class = field("window_class")?;
            let title = field("window_title_contains")?;
            if class.is_empty() && title.is_empty() {
                return Err("window scope requires a title or class".into());
            }
            if platform == "Macos" && !class.is_empty() {
                return Err("macOS does not support a window class condition".into());
            }
            (class, title)
        }
        _ => return Err("unknown exclusion scope".into()),
    };
    Ok(TargetExclusion {
        app: app.into(),
        title: title.into(),
        class: class.into(),
    })
}

fn read_entries(
    root: &Map<String, Value>,
    parent: &Path,
    notes: &mut Vec<String>,
) -> Result<Vec<Entry>, String> {
    let rows = match root.get("layout_entries") {
        None | Some(Value::Null) => &[][..],
        Some(rows) => rows
            .as_array()
            .ok_or("layout_entries must be an array")?
            .as_slice(),
    };
    let mut entries = Vec::new();
    let mut ids: BTreeSet<_> = rows
        .iter()
        .filter_map(|row| row["id"].as_str())
        .filter(|id| valid_id(id))
        .map(str::to_owned)
        .collect();
    let mut seen = BTreeSet::new();
    for (index, row) in rows.iter().enumerate() {
        let Some(path) = row
            .get("path")
            .and_then(Value::as_str)
            .and_then(|path| layout_path(parent, path))
        else {
            notes.push(format!(
                "layout_entries[{}] has no usable .kky, .yab or .bnz path",
                index
            ));
            continue;
        };
        let old_id = row.get("id").and_then(Value::as_str).map(str::to_owned);
        let id = if let Some(id) = old_id
            .as_ref()
            .filter(|id| valid_id(id) && seen.insert((*id).clone()))
        {
            id.clone()
        } else {
            let id = (index + 1..)
                .map(|n| format!("legacy-{n}"))
                .find(|candidate| ids.insert(candidate.clone()))
                .unwrap();
            notes.push(format!(
                "layout_entries[{index}] was assigned registration ID {id}"
            ));
            id
        };
        let label = ["alias", "layout_name"]
            .into_iter()
            .filter_map(|key| row.get(key).and_then(Value::as_str))
            .find(|label| !label.trim().is_empty())
            .map(str::to_owned);
        let order = row
            .get("order")
            .and_then(Value::as_u64)
            .unwrap_or(index as u64);
        entries.push(Entry {
            old_id,
            id,
            path,
            label,
            order,
        });
    }
    if entries.is_empty()
        && let Some(path) = root.get("last_layout_path").and_then(Value::as_str)
    {
        if let Some(path) = layout_path(parent, path) {
            entries.push(Entry {
                old_id: None,
                id: "legacy-last".into(),
                path,
                label: None,
                order: 0,
            });
        } else {
            notes.push("last_layout_path has no usable .kky, .yab or .bnz path".into());
        }
    }
    Ok(entries)
}

fn layout_path(parent: &Path, value: &str) -> Option<PathBuf> {
    if value.trim() != value || value.is_empty() || value.contains(['\r', '\n', '\0']) {
        return None;
    }
    let path = parent.join(value);
    path.extension()
        .is_some_and(|ext| {
            ["kky", "yab", "bnz"]
                .iter()
                .any(|name| ext.eq_ignore_ascii_case(name))
        })
        .then_some(path)
}

fn read_bool(map: &Map<String, Value>, key: &str, default: bool, notes: &mut Vec<String>) -> bool {
    match map.get(key) {
        None => default,
        Some(Value::Bool(value)) => *value,
        Some(value) => {
            notes.push(format!("{key}={value} is not a boolean; used {default}"));
            default
        }
    }
}

fn append_common(profile: &Map<String, Value>, ini: &mut String, notes: &mut Vec<String>) {
    let ratio = profile.get("char_key_overlap_ratio");
    let percent = match ratio {
        None => Some(35),
        Some(value) => value
            .as_f64()
            .and_then(|ratio| (0..=100).find(|&percent| f64::from(percent) / 100.0 == ratio)),
    };
    if let Some(percent) = percent {
        ini.push_str("legacy-default.timing.mode=overlap\n");
        writeln!(ini, "legacy-default.timing.overlap_min_percent={percent}").unwrap();
    } else if let Some(ratio) = ratio {
        notes.push(format!("char_key_overlap_ratio={ratio} cannot be represented as an integer percent; omitted the legacy timing fallback"));
    }
    for (old, new, default) in [
        ("char_key_continuous", "continuous", false),
        ("char_key_repeat_assigned", "repeat_assigned", false),
        ("char_key_repeat_unassigned", "repeat_unassigned", true),
    ] {
        let value = read_bool(profile, old, default, notes);
        writeln!(ini, "legacy-default.character.{new}={value}").unwrap();
    }
    let mut shortcuts = crate::shortcuts::Shortcuts::default();
    for (action, old) in [
        (crate::shortcuts::Action::Next, "switch_layout_shortcut"),
        (crate::shortcuts::Action::Toggle, "suspend_shortcut"),
        (crate::shortcuts::Action::Settings, "settings_shortcut"),
    ] {
        let Some(value) = profile.get(old) else {
            continue;
        };
        let name = action.setting();
        let result = crate::shortcuts::migrate(value).and_then(|value| {
            if let Some(value) = &value {
                shortcuts.parse(name, value)?;
                if let Err(error) = shortcuts.validate() {
                    shortcuts.parse(name, "")?;
                    return Err(error);
                }
            }
            Ok(value)
        });
        match result {
            Ok(Some(value)) => writeln!(ini, "{name}={value}").unwrap(),
            Ok(None) => (),
            Err(reason) => notes.push(format!("profile.{old}: {reason}; omitted this shortcut")),
        }
    }
    for (key, value) in profile {
        let slot = match key.as_str() {
            "thumb_left" => "left",
            "thumb_right" => "right",
            "extended_thumb1" => "ext1",
            "extended_thumb2" => "ext2",
            "char_key_overlap_ratio"
            | "char_key_continuous"
            | "char_key_repeat_assigned"
            | "char_key_repeat_unassigned"
            | "switch_layout_shortcut"
            | "suspend_shortcut"
            | "settings_shortcut" => continue,
            _ => {
                notes.push(format!("profile.{key} remains in the original settings"));
                continue;
            }
        };
        if let Err(reason) = append_thumb(value, slot, ini) {
            notes.push(format!(
                "profile.{key}: {reason}; omitted this thumb fallback"
            ));
        }
    }
}

fn append_thumb(value: &Value, slot: &str, ini: &mut String) -> Result<(), String> {
    let settings = value
        .as_object()
        .ok_or("expected a thumb settings object")?;
    let name = |key| match settings.get(key) {
        Some(value) => value
            .as_str()
            .ok_or_else(|| format!("{key} must be a string")),
        None => Ok("None"),
    };
    let boolean = |key| match settings.get(key) {
        Some(value) => value
            .as_bool()
            .ok_or_else(|| format!("{key} must be a boolean")),
        None => Ok(false),
    };
    let key = match name("key")? {
        "None" => "none",
        "Space" => "space",
        "Muhenkan" => "muhenkan",
        "Henkan" => "henkan",
        "Extended1" => "extended1",
        "Extended2" => "extended2",
        "Extended3" => "extended3",
        "Extended4" => "extended4",
        key => return Err(format!("unsupported thumb key {key:?}")),
    };
    let prefix = format!("legacy-default.thumb.{slot}");
    if key == "none" {
        writeln!(ini, "{prefix}.key=none").unwrap();
        return Ok(());
    }
    let tap = match name("single_press")? {
        "None" => "none",
        "SpaceKey" => "space",
        "Enable" if !key.starts_with("extended") => "native",
        "Enable" => return Err("an extended virtual key cannot emit a native tap".into()),
        "PrefixShift" => {
            return Err(
                "a prefix tap combined with held or timed chording needs manual review".into(),
            );
        }
        tap => return Err(format!("unsupported single_press {tap:?}")),
    };
    let mode = if boolean("continuous")? {
        "held"
    } else {
        "chord"
    };
    let repeat = boolean("repeat")? && tap != "none";
    writeln!(
        ini,
        "{prefix}.key={key}\n{prefix}.mode={mode}\n{prefix}.tap={tap}\n{prefix}.repeat={repeat}"
    )
    .unwrap();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kikyo_core::Timing;
    use kikyo_core::legacy::ThumbMode;
    use serde_json::json;

    #[test]
    fn exclusion_migration_keeps_app_scope_and_does_not_activate_disabled_rules() {
        let platform = if cfg!(windows) { "Windows" } else { "Macos" };
        let window = json!({
            "platform": platform, "scope": "Window",
            "app_id": if cfg!(windows) { "" } else { "example.Editor" },
            "executable_path": "C:/Original/editor.exe", "process_name": "editor.exe",
            "window_title_contains": "メモ\nenabled=true",
            "window_class": if cfg!(windows) { "Editor" } else { "" }
        });
        let disabled = json!({"platform":platform, "enabled":false, "process_name":"other.exe"});
        let input =
            json!({"excluded_targets":[window, disabled, {"platform":platform,"scope":"Window"}]});
        let migration = convert(input.to_string().as_bytes(), Path::new(".")).unwrap();
        let (_, fields) = Selection::settings(&migration.ini).unwrap();
        assert_eq!(fields.len(), 2);
        assert_eq!((fields[0].0, fields[0].1), ("enabled", "false"));
        assert_eq!(fields[1].0, "exclude-target");
        let rule = TargetExclusion::parse(fields[1].1).unwrap();
        assert_eq!(rule.title, "メモ\nenabled=true");
        assert_eq!(
            rule.app,
            if cfg!(windows) {
                "C:/Original/editor.exe"
            } else {
                "example.Editor"
            }
        );
        assert!(
            migration
                .notes
                .iter()
                .any(|note| note.contains("excluded_targets[2]: disabled"))
        );
        assert!(
            migration
                .notes
                .iter()
                .any(|note| note.contains("excluded_targets[3]: no supported"))
        );
    }

    #[test]
    fn conversion_reports_unrepresentable_ratio_and_preserves_pre_enabled_state() {
        let old = br#"{
            "last_layout_path": "example.kky", "enabled": false,
            "profile": {"char_key_overlap_ratio": 0.355, "thumb_left": {"key":"Space", "single_press":"PrefixShift"}},
            "autostart_enabled": true
        }"#;
        let migration = convert(old, Path::new(".")).unwrap();
        assert!(migration.ini.contains("enabled=false"));
        assert!(migration.ini.contains("active-layout=legacy-last"));
        assert!(!migration.ini.contains("legacy-default.timing."));
        assert!(migration.notes.iter().any(|note| note.contains("0.355")));
        assert!(
            migration
                .notes
                .iter()
                .any(|note| note.contains("profile.thumb_left"))
        );
        assert!(
            migration
                .notes
                .iter()
                .any(|note| note.contains("autostart_enabled"))
        );
        assert!(Selection::settings(&migration.ini).is_ok());
    }

    #[test]
    fn supported_keyboard_migrates_and_preserves_enabled() {
        let old = br#"{"last_layout_path":"example.kky","keyboard_type":"US101","enabled":true}"#;
        let migration = convert(old, Path::new(".")).unwrap();
        assert!(migration.ini.contains("active-layout=legacy-last"));
        assert!(migration.ini.contains("enabled=true"));
        assert!(migration.ini.contains("keymap=us101"));
    }

    #[test]
    fn conversion_resolves_every_whole_percent_and_keeps_registry_order() {
        for percent in 0..=100 {
            let old = format!(
                r#"{{"profile":{{"char_key_overlap_ratio":{}}}}}"#,
                f64::from(percent) / 100.0
            );
            let migration = convert(old.as_bytes(), Path::new(".")).unwrap();
            assert!(migration.ini.contains(&format!(
                "legacy-default.timing.overlap_min_percent={percent}\n"
            )));
            assert!(migration.ini.contains("enabled=false"));
        }
        let old = br#"{"active_layout_id":"unknown","layout_entries":[
            {"id":"second","order":1,"path":"a.bnz"},
            {"id":"legacy-1","order":0,"path":"b.yab"},
            {"id":"second","order":2,"path":"c.kky"}
        ]}"#;
        let migration = convert(old, Path::new(".")).unwrap();
        assert!(migration.ini.contains("active-layout=legacy-1"));
        assert!(
            migration.ini.find("[layout.legacy-1]").unwrap()
                < migration.ini.find("[layout.second]").unwrap()
        );
        assert!(migration.ini.contains("[layout.legacy-3]"));
        assert!(
            migration
                .notes
                .iter()
                .any(|note| note.contains("first entry"))
        );
    }

    struct TempFiles(PathBuf);
    impl Drop for TempFiles {
        fn drop(&mut self) {
            for name in [
                "settings.json",
                "result.ini",
                "missing.ini",
                "file.kky",
                "old.yab",
            ] {
                let _ = fs::remove_file(self.0.join(name));
            }
            let _ = fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn migration_preserves_inputs_and_loads_legacy_defaults_with_normal_precedence() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let files = TempFiles(
            std::env::temp_dir().join(format!("kikyo2-migration-{}-{unique}", std::process::id())),
        );
        fs::create_dir(&files.0).unwrap();
        let old = files.0.join("settings.json");
        let output = files.0.join("result.ini");
        let layout = files.0.join("file.kky");
        let old_layout = files.0.join("old.yab");
        let kky = "[ローマ字シフト無し]\na\n[拡張親指シフト1]\nb\n;@kikyo2 version=1\n;@kikyo2 timing.mode=lead\n;@kikyo2 timing.lead_max_percent=70\n";
        let yab = include_bytes!("../../../layout/NICOLA.yab");
        fs::write(&layout, kky).unwrap();
        fs::write(&old_layout, yab).unwrap();
        let payload = json!({
            "layout_entries": [
                {"id":"keep", "path":"old.yab", "order":0},
                {"id":"with-file", "path":"file.kky", "order":1}
            ],
            "active_layout_id":"keep",
            "profile": {
                "char_key_overlap_ratio":0.29, "char_key_continuous":true,
                "char_key_repeat_assigned":false, "char_key_repeat_unassigned":false,
                "thumb_left":{"key":"Muhenkan","continuous":true,"single_press":"Enable","repeat":true},
                "thumb_right":{"key":"Henkan","single_press":"SpaceKey"},
                "extended_thumb1":{"key":"Extended1","continuous":true}
            }
        })
        .to_string();
        fs::write(&old, &payload).unwrap();
        run(&old, &output).unwrap();
        let ini = fs::read_to_string(&output).unwrap();
        let compile = |ini: &str| {
            Selection::settings(ini)
                .unwrap()
                .0
                .read(Some(&output))
                .unwrap()
                .compile()
                .unwrap()
        };
        let migrated = compile(&ini);
        assert_eq!(
            migrated.timing,
            Timing::Overlap {
                minimum_percent: 29
            }
        );
        assert!(!migrated.repeat_assigned && !migrated.repeat_unassigned);
        assert!(ini.contains("legacy-default.thumb.right.mode=chord"));
        assert_eq!(migrated.thumbs.len(), 1);
        let thumb = &migrated.thumbs[0];
        assert_eq!(thumb.mode, ThumbMode::Held);
        assert_eq!(thumb.tap, Some(thumb.key));
        assert!(thumb.repeat);
        let file_selected = ini.replace("active-layout=keep", "active-layout=with-file");
        assert!(compile(&file_selected).thumbs.is_empty());
        fs::write(&layout, format!("{kky}\n[機能キー]\nF1,拡張1\n")).unwrap();
        let extended = compile(&file_selected);
        assert_eq!(extended.thumbs.len(), 1);
        assert_eq!(
            extended.thumbs[0].key,
            kikyo_core::legacy::physical_key(0x3b, false)
        );
        assert_eq!(extended.thumbs[0].mode, ThumbMode::Held);
        assert_eq!(extended.thumbs[0].tap, None);
        fs::write(&layout, kky).unwrap();
        let disabled = ini.replace(
            "[layout.keep]",
            "[layout.keep]\noverride.thumb.left.key=none",
        );
        assert!(compile(&disabled).thumbs.is_empty());
        assert_eq!(
            compile(&file_selected).timing,
            Timing::Lead {
                maximum_percent: 70
            }
        );
        let overridden = format!(
            "{file_selected}\noverride.timing.mode=fixed\noverride.timing.max_skew_ms=20\noverride.timing.min_overlap_ms=4\n"
        );
        assert_eq!(
            compile(&overridden).timing,
            Timing::Fixed {
                max_skew: 20_000,
                min_overlap: 4_000
            }
        );
        assert!(run(&old, &output).is_err());
        assert_eq!(fs::read_to_string(&output).unwrap(), ini);
        assert_eq!(fs::read_to_string(&old).unwrap(), payload);
        assert_eq!(fs::read_to_string(&layout).unwrap(), kky);
        assert_eq!(fs::read(&old_layout).unwrap(), yab);

        let missing = files.0.join("missing.ini");
        fs::write(&old, br#"{"last_layout_path":"missing.kky"}"#).unwrap();
        assert!(run(&old, &missing).is_err());
        assert!(!missing.exists());
    }
}
