use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use kikyo_core::legacy::{
    Cell, Document, FunctionTarget, KeySpec, KeyStroke, KeyboardMap, Location, Modifiers,
    ProfileOptions, SequentialShifts, ThumbChord, ThumbMode, ThumbOption, ThumbTap, new_ax,
    new_jis_106, new_us_101, physical_key,
};
use kikyo_core::{Key, Layout, Timing};
use serde_json::{Value, json};

const DEFAULT_TIMING: Timing = Timing::Lead {
    maximum_percent: 50,
};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Planes {
    pub active: bool,
    #[serde(skip)]
    pub help: crate::layout_help::Index,
    #[serde(with = "plane_name")]
    pub name: std::sync::Arc<str>,
    pub base: Layout<Cell>,
    #[serde(default)]
    pub sequential: SequentialShifts,
    pub thumbs: Vec<Thumb>,
    pub timing: Timing,
    pub repeat_assigned: bool,
    pub repeat_unassigned: bool,
    pub character_keys: std::collections::BTreeSet<Key>,
    pub virtual_thumbs: std::collections::BTreeSet<Key>,
    pub pinky_shifts: Vec<Thumb>,
    #[serde(with = "plane_ime_keys")]
    pub ime_keys: BTreeMap<Key, KeySpec>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Thumb {
    pub key: Key,
    pub mode: ThumbMode,
    pub tap: Option<Key>,
    pub repeat: bool,
    pub plane: Option<Layout<Cell>>,
}

mod plane_name {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::sync::Arc;

    pub fn serialize<S: Serializer>(name: &str, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(name)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<str>, D::Error> {
        String::deserialize(deserializer).map(Into::into)
    }
}

mod plane_ime_keys {
    use super::{BTreeMap, Key, KeySpec};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        keys: &BTreeMap<Key, KeySpec>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(keys)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<Key, KeySpec>, D::Error> {
        Vec::<(Key, KeySpec)>::deserialize(deserializer).map(|keys| keys.into_iter().collect())
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Selection {
    builtin: Option<Profile>,
    file: Option<PathBuf>,
    registration: Option<(String, ProfileOptions)>,
    legacy_defaults: ProfileOptions,
    keymap: Option<String>,

    active_line: usize,
    layouts: Vec<RegisteredLayout>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct RegisteredLayout {
    pub id: String,
    pub label: String,
    pub active: bool,
}

pub(crate) fn tray_layouts(path: &Path) -> Vec<RegisteredLayout> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| {
            Selection::settings(&text)
                .ok()
                .map(|(selection, _)| selection.layouts)
        })
        .unwrap_or_default()
}

type Setting<'a> = (&'a str, &'a str, Location);

struct Registration<'a> {
    header: Location,
    display_name: Option<&'a str>,
    selection: Selection,
    overrides: Vec<Setting<'a>>,
}

impl Selection {
    pub(crate) fn has_layout(&self) -> bool {
        self.file.is_some() || self.builtin.is_some()
    }

    /// Common layout settings are separated from the platform's global fields.
    pub(crate) fn settings(text: &str) -> Result<(Self, Vec<Setting<'_>>), String> {
        let mut direct = Self::default();
        let mut active = None;
        let mut registrations = BTreeMap::<&str, Registration<'_>>::new();
        let mut section = None;
        let mut platform = Vec::new();
        let mut legacy_fields = Vec::new();
        for (index, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let line = raw.trim();
            let at = Location {
                line: index + 1,
                column: raw[..raw.len() - raw.trim_start().len()].chars().count() + 1,
            };
            let invalid = |message: &str| format!("{}:{}: {message}", at.line, at.column);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                let id = line
                    .strip_prefix("[layout.")
                    .and_then(|part| part.strip_suffix(']'))
                    .filter(|id| valid_id(id))
                    .ok_or_else(|| invalid("expected [layout.<id>]"))?;
                if registrations
                    .insert(
                        id,
                        Registration {
                            header: at,
                            display_name: None,
                            selection: Self::default(),
                            overrides: Vec::new(),
                        },
                    )
                    .is_some()
                {
                    return Err(invalid("duplicate layout registration"));
                }
                section = Some(id);
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .map(|(key, value)| (key.trim(), value.trim()))
                .ok_or_else(|| invalid("expected key=value"))?;
            if let Some(id) = section {
                let entry = registrations.get_mut(id).unwrap();
                if let Some(key) = key.strip_prefix("override.") {
                    entry.overrides.push((
                        key,
                        value,
                        Location {
                            column: at.column + "override.".len(),
                            ..at
                        },
                    ));
                } else if key == "display-name" {
                    if entry.display_name.is_none() {
                        entry.display_name = Some(value);
                    }
                } else if !entry.selection.parse(key, value).map_err(invalid)? {
                    return Err(invalid(
                        "expected profile, layout, keymap, display-name or override.* in a layout registration",
                    ));
                }
            } else if let Some(key) = key.strip_prefix("legacy-default.") {
                legacy_fields.push((
                    key,
                    value,
                    Location {
                        column: at.column + "legacy-default.".len(),
                        ..at
                    },
                ));
            } else if key == "active-layout" {
                if active.is_some() || !valid_id(value) {
                    return Err(invalid("active-layout must designate one registration"));
                }
                active = Some((value, at));
            } else if !direct.parse(key, value).map_err(invalid)? {
                platform.push((key, value, at));
            }
        }
        direct.legacy_defaults =
            ProfileOptions::from_entries(legacy_fields).map_err(|error| error.to_string())?;
        let Some((active_id, at)) = active else {
            if let Some(entry) = registrations.values().min_by_key(|entry| entry.header.line) {
                return Err(format!(
                    "{}:{}: active-layout is required before the registrations",
                    entry.header.line, entry.header.column
                ));
            }
            return Ok((direct, platform));
        };
        let invalid_active = |message: &str| format!("{}:{}: {message}", at.line, at.column);
        if direct.builtin.is_some() || direct.file.is_some() {
            return Err(invalid_active(
                "active-layout cannot be combined with a top-level profile or layout",
            ));
        }
        if !registrations.contains_key(active_id) {
            return Err(invalid_active(
                "active-layout does not refer to a registered layout",
            ));
        }

        let mut registrations: Vec<_> = registrations.into_iter().collect();
        registrations.sort_unstable_by_key(|(_, entry)| entry.header.line);
        let mut layouts = Vec::with_capacity(registrations.len());
        let mut selected = Self::default();
        for (id, mut entry) in registrations {
            if entry.selection.builtin.is_none() && entry.selection.file.is_none() {
                return Err(format!(
                    "{}:{}: [layout.{id}] needs a profile or layout",
                    entry.header.line, entry.header.column
                ));
            }
            let label = entry
                .display_name
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| {
                    if let Some(file) = &entry.selection.file {
                        file.to_str()
                            .unwrap_or(id)
                            .rsplit(['/', '\\'])
                            .next()
                            .unwrap_or(id)
                    } else {
                        entry.selection.builtin.unwrap().display_name()
                    }
                });
            layouts.push(RegisteredLayout {
                id: id.to_owned(),
                label: label.to_owned(),
                active: id == active_id,
            });
            let overrides =
                ProfileOptions::from_entries(entry.overrides).map_err(|error| error.to_string())?;
            if id == active_id {
                entry.selection.registration = Some((id.to_owned(), overrides));
                selected = entry.selection;
            }
        }
        selected.legacy_defaults = direct.legacy_defaults;
        selected.keymap = selected.keymap.or(direct.keymap);

        let mut counts = BTreeMap::new();
        for layout in &layouts {
            *counts.entry(layout.label.clone()).or_insert(0) += 1;
        }
        let mut positions = BTreeMap::new();
        for layout in &mut layouts {
            if counts[&layout.label] > 1 {
                let position = positions.entry(layout.label.clone()).or_insert(0);
                *position += 1;
                layout.label = format!("{}（{}）", layout.label, position);
            }
        }
        selected.active_line = at.line;
        selected.layouts = layouts;
        Ok((selected, platform))
    }

    fn display_name(&self) -> &str {
        if let Some(layout) = self.layouts.iter().find(|layout| layout.active) {
            &layout.label
        } else if let Some(file) = &self.file {
            file.to_str()
                .and_then(|path| path.rsplit(['/', '\\']).next())
                .unwrap_or("配列未登録")
        } else {
            self.builtin.map_or("配列未登録", Profile::display_name)
        }
    }

    pub(crate) fn parse(&mut self, key: &str, value: &str) -> Result<bool, &'static str> {
        match key {
            "profile" | "layout" if self.builtin.is_some() || self.file.is_some() => {
                Err("choose exactly one profile or layout")
            }
            "profile" => {
                self.builtin = Some(Profile::parse(value).ok_or("unknown profile")?);
                Ok(true)
            }
            "layout" if !value.is_empty() => {
                self.file = Some(PathBuf::from(value));
                Ok(true)
            }
            "layout" => Err("layout needs a path"),
            "keymap" if !value.is_empty() && self.keymap.is_none() => {
                self.keymap = Some(value.to_owned());
                Ok(true)
            }
            "keymap" => Err("keymap needs one name or path"),
            _ => Ok(false),
        }
    }

    pub(crate) fn read(&self, config: Option<&Path>) -> Result<Snapshot, String> {
        let source = if let Some(file) = &self.file {
            let parent = config.and_then(Path::parent).unwrap_or(Path::new("."));
            let path = parent.join(file);
            if !path.extension().is_some_and(|ext| {
                ["kky", "yab", "bnz"]
                    .iter()
                    .any(|item| ext.eq_ignore_ascii_case(item))
            }) {
                return Err(format!("{}: expected .kky, .yab or .bnz", path.display()));
            }
            let bytes = read_limited(&path, MAX_CONFIG_BYTES)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            Snapshot::File { path, bytes }
        } else {
            let profile = self.builtin.ok_or("配列が登録されていません")?;
            let filename = profile.filename();
            let local = config
                .and_then(Path::parent)
                .map(|parent| parent.join("layouts").join(filename));
            let path = match local.filter(|path| path.is_file()) {
                Some(path) => path,
                None => distributed_layout(filename)?,
            };
            let bytes = read_limited(&path, MAX_CONFIG_BYTES)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            Snapshot::File { path, bytes }
        };
        let keymap = self
            .keymap
            .as_deref()
            .or_else(|| (self.builtin == Some(Profile::Shingetsu)).then_some("us101"));
        let source = match keymap {
            None | Some("jis106") => source,
            Some(name @ ("us101" | "ax")) => Snapshot::Mapped {
                source: Box::new(source),
                map: MapSource::Builtin(name.to_owned()),
            },
            Some(file) => {
                let path = config
                    .and_then(Path::parent)
                    .unwrap_or(Path::new("."))
                    .join(file);
                let bytes = read_limited(&path, MAX_CONFIG_BYTES)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                Snapshot::Mapped {
                    source: Box::new(source),
                    map: MapSource::File { path, bytes },
                }
            }
        };
        let source = match &self.registration {
            Some((id, overrides)) => Snapshot::Registered {
                source: Box::new(source),
                id: id.clone(),
                overrides: overrides.clone(),
                settings: config.unwrap_or(Path::new("settings")).to_owned(),
            },
            None => source,
        };
        Ok(if self.legacy_defaults == ProfileOptions::default() {
            source
        } else {
            Snapshot::LegacyDefaults {
                source: Box::new(source),
                options: self.legacy_defaults.clone(),
                settings: config.unwrap_or(Path::new("settings")).to_owned(),
            }
        })
    }
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum MapSource {
    Builtin(String),
    File { path: PathBuf, bytes: Vec<u8> },
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Snapshot {
    Mapped {
        source: Box<Self>,
        map: MapSource,
    },
    File {
        path: PathBuf,
        bytes: Vec<u8>,
    },
    Registered {
        source: Box<Self>,
        id: String,
        overrides: ProfileOptions,
        settings: PathBuf,
    },
    LegacyDefaults {
        source: Box<Self>,
        options: ProfileOptions,
        settings: PathBuf,
    },
}

impl Snapshot {
    pub(crate) fn definition(&mut self) -> (&mut PathBuf, &mut Vec<u8>) {
        match self {
            Self::File { path, bytes } => (path, bytes),
            Self::Registered { source, .. }
            | Self::LegacyDefaults { source, .. }
            | Self::Mapped { source, .. } => source.definition(),
        }
    }

    pub(crate) fn compile_definition(&self) -> Result<Planes, String> {
        match self {
            Self::Registered { source, .. } | Self::LegacyDefaults { source, .. } => {
                source.compile_definition()
            }
            _ => self.compile(),
        }
    }

    pub(crate) fn compile(&self) -> Result<Planes, String> {
        self.compile_for_runtime(false)
    }

    pub(crate) fn compile_for_runtime(&self, build_help: bool) -> Result<Planes, String> {
        self.compile_with(None, None, None, &new_jis_106(), build_help)
    }

    pub(crate) fn keyboard_map(&self) -> Result<KeyboardMap, String> {
        match self {
            Self::File { .. } => Ok(new_jis_106()),
            Self::Mapped { map, .. } => match map {
                MapSource::Builtin(name) if name == "ax" => Ok(new_ax()),
                MapSource::Builtin(_) => Ok(new_us_101()),
                MapSource::File { path, bytes } => KeyboardMap::from_bytes(bytes)
                    .map_err(|error| format!("{}: {error}", path.display())),
            },
            Self::Registered { source, .. } | Self::LegacyDefaults { source, .. } => {
                source.keyboard_map()
            }
        }
    }

    pub(crate) fn inspect(&self) -> Result<Value, String> {
        let report = self.inspect_settings();
        match report["definitionError"].as_str() {
            Some(error) => Err(error.to_owned()),
            None => Ok(report),
        }
    }

    pub(crate) fn inspect_settings(&self) -> Value {
        let mut report = json!({
            "registration": null,
            "thumb": {
                "left": setting(json!({"key":"none"}), "default", None),
                "right": setting(json!({"key":"none"}), "default", None),
                "ext1": setting(json!({"key":"none"}), "default", None),
                "ext2": setting(json!({"key":"none"}), "default", None)
            }
        });
        if let Err(error) = self.compile_with(None, None, Some(&mut report), &new_jis_106(), false)
            && report["definitionError"].is_null()
        {
            report["definitionError"] = json!(error);
        }
        report
    }

    fn compile_with(
        &self,
        registration: Option<(&ProfileOptions, &Path)>,
        legacy: Option<(&ProfileOptions, &Path)>,
        mut report: Option<&mut Value>,
        map: &KeyboardMap,
        build_help: bool,
    ) -> Result<Planes, String> {
        let (path, bytes) = match self {
            Self::File { path, bytes } => (path.as_path(), bytes.as_slice()),
            Self::Mapped { source, map } => {
                let map = match map {
                    MapSource::Builtin(name) if name == "ax" => new_ax(),
                    MapSource::Builtin(_) => new_us_101(),
                    MapSource::File { path, bytes } => KeyboardMap::from_bytes(bytes)
                        .map_err(|error| format!("{}: {error}", path.display()))?,
                };
                return source.compile_with(registration, legacy, report, &map, build_help);
            }
            Self::Registered {
                source,
                id,
                overrides,
                settings,
            } => {
                if let Some(report) = report.as_deref_mut() {
                    report["registration"] = json!(id);
                }
                return source.compile_with(
                    Some((overrides, settings)),
                    legacy,
                    report,
                    map,
                    build_help,
                );
            }
            Self::LegacyDefaults {
                source,
                options,
                settings,
            } => {
                return source.compile_with(
                    registration,
                    Some((options, settings)),
                    report,
                    map,
                    build_help,
                );
            }
        };
        let document = Document::from_named_bytes(path, bytes, map)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let sources = [
            registration.map(|(options, path)| (options, "registration", Some(path))),
            Some((&document.profile, "layout", Some(path))),
            legacy.map(|(options, path)| (options, "legacy-default", Some(path))),
        ];
        if let Some(report) = report.as_deref_mut() {
            report["keymap"] = json!(map.name);
            report["keymapKeys"] = json!(map.key_names().collect::<Vec<_>>());
        }
        let mut options = sources
            .iter()
            .rev()
            .flatten()
            .fold(ProfileOptions::default(), |options, (overrides, _, _)| {
                options.with_overrides(overrides)
            });
        // Resolve explicit assignments first so defaults can yield to a key already in use.
        for (slot, key) in [("left", "muhenkan"), ("right", "henkan")] {
            if !options.thumbs.iter().any(|thumb| thumb.slot == slot) {
                options.thumbs.push(ThumbOption {
                    slot,
                    key: key.into(),
                    mode: ThumbMode::Continuous,
                    tap: ThumbTap::Native,
                    repeat: false,
                    at: Location { line: 1, column: 1 },
                });
            }
        }
        let uses_kana = document.section("ローマ字シフト無し").is_none()
            && document.section("かなシフト無し").is_some();
        let thumb_section = |slot: &str| {
            let prefix = if uses_kana { "かな" } else { "ローマ字" };
            match slot {
                "left" => format!("{prefix}左親指シフト"),
                "right" => format!("{prefix}右親指シフト"),
                "ext1" => "拡張親指シフト1".into(),
                _ => "拡張親指シフト2".into(),
            }
        };
        let continuous = options.continuous.unwrap_or(false);
        let timing = options.timing.unwrap_or(DEFAULT_TIMING);
        let repeat_assigned = options.repeat_assigned.unwrap_or(true);
        let repeat_unassigned = options.repeat_unassigned.unwrap_or(true);
        let source_from = |skip, defined: &dyn Fn(&ProfileOptions) -> bool| {
            sources[skip..]
                .iter()
                .flatten()
                .find(|(options, _, _)| defined(options))
                .map_or(("default", None), |&(_, kind, path)| (kind, path))
        };
        let source = |defined: &dyn Fn(&ProfileOptions) -> bool| source_from(0, defined);
        if let Some(report) = report.as_deref_mut() {
            report["layout"] = json!({"path": path, "name": document.name});
            report["layout"]["input"] = json!(if uses_kana { "kana" } else { "romaji" });
            report["thumbPlanes"] = json!(
                ["left", "right", "ext1", "ext2"]
                    .into_iter()
                    .filter(|slot| document.section(&thumb_section(slot)).is_some())
                    .collect::<Vec<_>>()
            );
            report["timing"] = sourced(timing_value(timing), source(&|p| p.timing.is_some()));
            let timing_base = document
                .profile
                .timing
                .map(|timing| (timing, ("layout", Some(path))))
                .or_else(|| {
                    let (options, path) = legacy?;
                    Some((options.timing?, ("legacy-default", Some(path))))
                })
                .unwrap_or((DEFAULT_TIMING, ("default", None)));
            report["timingBase"] = sourced(timing_value(timing_base.0), timing_base.1);
            report["character"] = json!({
                "continuous": sourced(json!(continuous), source(&|p| p.continuous.is_some())),
                "repeat_assigned": sourced(json!(repeat_assigned), source(&|p| p.repeat_assigned.is_some())),
                "repeat_unassigned": sourced(json!(repeat_unassigned), source(&|p| p.repeat_unassigned.is_some()))
            });
            let character_base = |field: fn(&ProfileOptions) -> Option<bool>, default| {
                let value = sources[1..]
                    .iter()
                    .flatten()
                    .find_map(|(options, _, _)| field(options))
                    .unwrap_or(default);
                sourced(value.into(), source_from(1, &|p| field(p).is_some()))
            };
            report["characterBase"] = json!({
                "continuous": character_base(|p| p.continuous, false),
                "repeat_assigned": character_base(|p| p.repeat_assigned, true),
                "repeat_unassigned": character_base(|p| p.repeat_unassigned, true),
            });
            for slot in ["left", "right", "ext1", "ext2"] {
                report["thumbBase"][slot] =
                    json!(source_from(1, &|p| p.thumbs.iter().any(|entry| entry.slot == slot)).0);
            }
        }
        let section = if uses_kana {
            "かなシフト無し"
        } else {
            "ローマ字シフト無し"
        };
        let compile = |section| {
            document
                .compile(section, map, continuous)
                .map(|compiled| compiled.layout)
                .map_err(|error| format!("{}: {error}", path.display()))
        };
        let base_section = section;
        let mut thumbs: Vec<Thumb> = Vec::new();
        let mut chord_thumbs = Vec::new();
        let mut virtual_thumbs = std::collections::BTreeSet::new();
        let space = physical_key(0x39, false);
        for thumb in &options.thumbs {
            let (kind, source_path) =
                source(&|p| p.thumbs.iter().any(|entry| entry.slot == thumb.slot));
            let inherited = kind == "legacy-default";
            let origin = source_path.unwrap_or(path);
            let mut describe_thumb = |unavailable: Option<&str>| {
                if let Some(report) = report.as_deref_mut() {
                    let value = if thumb.key == "none" || unavailable.is_some() {
                        json!({"key":"none"})
                    } else {
                        json!({
                            "key": thumb.key,
                            "mode": match thumb.mode {
                                ThumbMode::Held => "held",
                                ThumbMode::Prefix => "prefix",
                                ThumbMode::Chord => "chord",
                                ThumbMode::Continuous => "continuous",
                            },
                            "tap": match thumb.tap { ThumbTap::None => "none", ThumbTap::Native => "native", ThumbTap::Space => "space" },
                            "repeat": thumb.repeat
                        })
                    };
                    let mut item = setting(value, kind, source_path);
                    if let Some(reason) = unavailable {
                        item["unavailable"] = json!({"reason":reason, "requested_key":thumb.key});
                    }
                    report["thumb"][thumb.slot] = item;
                }
            };
            if thumb.key == "none" {
                describe_thumb(None);
                continue;
            }
            let section = thumb_section(thumb.slot);
            if (inherited || kind == "default") && document.section(&section).is_none() {
                describe_thumb(Some("missing-plane"));
                continue;
            }
            let at = |message: &str| {
                format!(
                    "{}: {}:{}: {message}",
                    origin.display(),
                    thumb.at.line,
                    thumb.at.column
                )
            };
            describe_thumb(None);
            macro_rules! thumb_try {
                ($result:expr, $field:literal) => {
                    match $result {
                        Ok(value) => value,
                        Err(error) => {
                            let Some(report) = report.as_deref_mut() else {
                                return Err(error);
                            };
                            if report["definitionError"].is_null() {
                                report["definitionError"] = json!(error);
                            }
                            report["thumbErrors"][thumb.slot] = json!({
                                "field": $field,
                                "message": error,
                            });
                            continue;
                        }
                    }
                };
            }
            let virtual_source = if inherited {
                document.inherited_extended_thumb_source(&thumb.key, thumb.at)
            } else {
                document.extended_thumb_source(&thumb.key, thumb.at)
            }
            .map_err(|error| {
                if origin == path {
                    format!("{}: {error}", path.display())
                } else {
                    at(&format!(
                        "function-key assignment in {}: {error}",
                        path.display()
                    ))
                }
            });
            let virtual_source = thumb_try!(virtual_source, "key");
            let key = virtual_source.or_else(|| map.key_named(&thumb.key));
            if kind == "default" && key.is_none() {
                describe_thumb(Some("missing-physical-source"));
                continue;
            }
            if inherited
                && key.is_none()
                && matches!(
                    thumb.key.as_str(),
                    "extended1" | "extended2" | "extended3" | "extended4"
                )
            {
                describe_thumb(Some("missing-physical-source"));
                continue;
            }
            let key = thumb_try!(
                key.ok_or_else(|| at("unknown or unsupported thumb key on the keyboard map")),
                "key"
            );
            if virtual_source.is_some() {
                if thumb.tap == ThumbTap::Native {
                    thumb_try!(
                        Err::<(), _>(at("an extended virtual thumb cannot use tap=native")),
                        "tap"
                    );
                }
                #[cfg(target_os = "macos")]
                if !crate::macos::supports_virtual_thumb(key) {
                    if inherited {
                        describe_thumb(Some("unsupported-physical-source"));
                        continue;
                    }
                    thumb_try!(
                        Err::<(), _>(at(
                            "this physical source is not supported for extended thumbs on macOS",
                        )),
                        "key"
                    );
                }
                virtual_thumbs.insert(key);
            }
            if thumbs.iter().any(|other| key == other.key)
                || chord_thumbs
                    .iter()
                    .any(|other: &ThumbChord| key == other.key)
            {
                if kind == "default" {
                    describe_thumb(Some("key-in-use"));
                    continue;
                }
                thumb_try!(
                    Err::<(), _>(at("another thumb slot already uses this key")),
                    "key"
                );
            }
            let plane = thumb_try!(
                document
                    .compile(&section, map, continuous && thumb.mode != ThumbMode::Prefix)
                    .map_err(|error| if document.section(&section).is_some() {
                        format!("{}: {error}", path.display())
                    } else {
                        at(&format!("thumb plane [{section}]: {error}"))
                    }),
                "key"
            )
            .layout;
            let tap = match thumb.tap {
                ThumbTap::None => None,
                ThumbTap::Native => Some(key),
                ThumbTap::Space => Some(space),
            };
            if matches!(thumb.mode, ThumbMode::Chord | ThumbMode::Continuous) {
                let tap = tap.map_or(Cell::Suppress, |key| {
                    Cell::Sequence(vec![KeyStroke {
                        key: KeySpec::Scancode(key.0 & 0x7fff, key.0 & 0x8000 != 0),
                        mods: Modifiers::default(),
                    }])
                });
                chord_thumbs.push(ThumbChord {
                    key,
                    plane,
                    tap,
                    repeat: thumb.repeat,
                    continuous: thumb.mode == ThumbMode::Continuous,
                });
                continue;
            }
            thumbs.push(Thumb {
                key,
                mode: thumb.mode,
                tap,
                repeat: thumb.repeat,
                plane: Some(plane),
            });
        }
        let mut base = compile(base_section)?;
        if !chord_thumbs.is_empty() {
            base = base.with_thumb_chords(&chord_thumbs);
            for thumb in thumbs
                .iter_mut()
                .filter(|thumb| thumb.mode == ThumbMode::Held)
            {
                thumb.plane = thumb
                    .plane
                    .as_ref()
                    .map(|plane| plane.with_thumb_chords(&chord_thumbs));
            }
        }
        let ime_keys: BTreeMap<_, _> = document
            .function_swaps
            .iter()
            .filter_map(|swap| match swap.to {
                FunctionTarget::ImeOn => Some((swap.from, KeySpec::ImeOn)),
                FunctionTarget::ImeOff => Some((swap.from, KeySpec::ImeOff)),
                _ => None,
            })
            .collect();
        let mut pinky_shifts = Vec::new();
        let pinky_section = if uses_kana {
            "かな小指シフト"
        } else {
            "ローマ字小指シフト"
        };
        if document.section(pinky_section).is_some() {
            for scan in [0x2a, 0x36] {
                let key = physical_key(scan, false);
                if !virtual_thumbs.contains(&key)
                    && !ime_keys.contains_key(&key)
                    && !thumbs.iter().any(|thumb| thumb.key == key)
                {
                    pinky_shifts.push(Thumb {
                        key,
                        mode: ThumbMode::Held,
                        tap: None,
                        repeat: false,
                        plane: Some(compile(pinky_section)?),
                    });
                }
            }
        }
        let sequential = document
            .sequential_shifts(section, map, &base)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if thumbs
            .iter()
            .chain(&pinky_shifts)
            .map(|thumb| thumb.key)
            .chain(ime_keys.keys().copied())
            .any(|key| {
                sequential.postfix.contains_key(&key)
                    || sequential
                        .prefixes
                        .iter()
                        .any(|plane| plane.path.last() == Some(&key))
            })
        {
            return Err(format!(
                "{}: sequential shift key conflicts with a thumb, pinky or IME key",
                path.display()
            ));
        }
        if let Some(report) = report {
            report["layout"]["prefixPlanes"] = json!(sequential.prefixes.len());
            report["layout"]["postfixKeys"] = json!(sequential.postfix.len());
        }
        Ok(Planes {
            active: true,
            help: if build_help {
                crate::layout_help::Index::new(
                    map,
                    uses_kana,
                    &base,
                    &sequential,
                    &thumbs,
                    &pinky_shifts,
                )
            } else {
                Default::default()
            },
            name: document
                .name
                .unwrap_or_else(|| {
                    path.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                })
                .into(),
            base,
            sequential,
            thumbs,
            timing,
            repeat_assigned,
            repeat_unassigned,
            character_keys: map.matrix_keys().collect(),
            virtual_thumbs,
            pinky_shifts,
            ime_keys,
        })
    }
}

fn setting(value: Value, kind: &str, path: Option<&Path>) -> Value {
    let mut source = json!({"kind": kind});
    if let Some(path) = path {
        source["path"] = json!(path.to_string_lossy());
    }
    json!({"value": value, "source": source})
}

fn sourced(value: Value, (kind, path): (&str, Option<&Path>)) -> Value {
    setting(value, kind, path)
}

fn timing_value(timing: Timing) -> Value {
    match timing {
        Timing::Fixed {
            max_skew,
            min_overlap,
        } => json!({
            "mode":"fixed", "max_skew_ms":max_skew / 1000, "min_overlap_ms":min_overlap / 1000
        }),
        Timing::Overlap { minimum_percent } => {
            json!({"mode":"overlap", "overlap_min_percent":minimum_percent})
        }
        Timing::Lead { maximum_percent } => {
            json!({"mode":"lead", "lead_max_percent":maximum_percent})
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Profile {
    Shingeta,
    ShingetaKana,
    NaginataHorizontal,
    NaginataVertical,
    Shingetsu,
}

impl Profile {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "shingeta" => Some(Self::Shingeta),
            "shingeta-kana" => Some(Self::ShingetaKana),
            "naginata-horizontal" => Some(Self::NaginataHorizontal),
            "naginata-vertical" => Some(Self::NaginataVertical),
            "shingetsu" => Some(Self::Shingetsu),
            _ => None,
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            Self::Shingeta => "新下駄配列",
            Self::ShingetaKana => "新下駄配列（かな）",
            Self::NaginataHorizontal => "薙刀式 v17 横書き",
            Self::NaginataVertical => "薙刀式 v17 縦書き",
            Self::Shingetsu => "新月配列",
        }
    }

    pub(crate) fn filename(self) -> &'static str {
        match self {
            Self::Shingeta => "新下駄配列.kky",
            Self::ShingetaKana => "新下駄配列かな.kky",
            Self::NaginataHorizontal => "薙刀式配列v17ベスト版(JIS横書き).kky",
            Self::NaginataVertical => "薙刀式配列v17ベスト版(JIS縦書き).kky",
            Self::Shingetsu => "新月配列.kky",
        }
    }
}

pub(crate) enum UpdateRequest {
    Reload,
    Select(String),
    Next,
    Poll,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum LiveIme {
    #[default]
    Auto,
    #[cfg(windows)]
    Focused,
    #[cfg(windows)]
    Imm,
    Always,
}

#[derive(Clone, PartialEq)]
pub(crate) struct LiveOptions {
    pub ime: LiveIme,
    pub help_enabled: bool,
    pub help_position: crate::layout_help::Position,
    pub help_duration: Option<Duration>,
    pub shortcuts: crate::shortcuts::Shortcuts,
}

impl From<LiveIme> for LiveOptions {
    fn from(ime: LiveIme) -> Self {
        Self {
            ime,
            help_enabled: false,
            help_position: Default::default(),
            help_duration: None,
            shortcuts: Default::default(),
        }
    }
}

type LiveSelector = fn(&str) -> Result<(Selection, LiveOptions), Box<dyn std::error::Error>>;

#[derive(PartialEq)]
pub(crate) struct LiveSnapshot {
    layout: Option<Snapshot>,
    pub layout_label: Arc<str>,
    options: LiveOptions,
}
impl LiveSnapshot {
    pub(crate) fn initial(
        selection: &Selection,
        config: Option<&Path>,
        options: LiveOptions,
    ) -> (Self, Planes, bool) {
        let initial = Self::load(selection, config, options.clone()).and_then(|snapshot| {
            let planes = snapshot.compile()?.planes;
            Ok((snapshot, planes))
        });
        let (snapshot, planes) = match initial {
            Ok(initial) => initial,
            Err(error) => {
                eprintln!("Kikyo2: {error}");
                (
                    Self {
                        layout: None,
                        layout_label: "配列未登録".into(),
                        options,
                    },
                    Planes::inactive(),
                )
            }
        };
        let needs_settings = !planes.active;
        (snapshot, planes, needs_settings)
    }

    fn load(
        selection: &Selection,
        config: Option<&Path>,
        options: LiveOptions,
    ) -> Result<Self, String> {
        Ok(Self {
            layout: selection
                .has_layout()
                .then(|| selection.read(config))
                .transpose()?,
            layout_label: selection.display_name().into(),
            options,
        })
    }

    fn read(config: &Path, text: &str, select: LiveSelector) -> Result<Self, String> {
        let (selection, options) =
            select(text).map_err(|error| format!("{}: {error}", config.display()))?;
        Self::load(&selection, Some(config), options)
    }
    fn compile(&self) -> Result<LiveUpdate, String> {
        Ok(LiveUpdate {
            planes: self
                .layout
                .as_ref()
                .map(|layout| layout.compile_for_runtime(self.options.help_enabled))
                .transpose()?
                .unwrap_or_else(Planes::inactive),
            layout_label: self.layout_label.clone(),
            options: self.options.clone(),
        })
    }
}

impl Planes {
    fn inactive() -> Self {
        Self {
            active: false,
            help: Default::default(),
            name: "".into(),
            base: Layout::new(Vec::new()).expect("empty layout"),
            sequential: SequentialShifts::default(),
            thumbs: Vec::new(),
            timing: DEFAULT_TIMING,
            repeat_assigned: false,
            repeat_unassigned: true,
            character_keys: Default::default(),
            virtual_thumbs: Default::default(),
            pinky_shifts: Vec::new(),
            ime_keys: BTreeMap::new(),
        }
    }
}
pub(crate) struct LiveUpdate {
    pub planes: Planes,
    pub layout_label: Arc<str>,
    pub options: LiveOptions,
}

pub(crate) struct Updates {
    // Dropping the sender stops the watcher without blocking the input loop.
    requests: mpsc::Sender<UpdateRequest>,
    ready: Receiver<Result<LiveUpdate, String>>,
}

impl Updates {
    pub(crate) fn watch(
        config: PathBuf,
        initial: LiveSnapshot,
        select: LiveSelector,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let (send_request, requests) = mpsc::channel();
        let (tx, ready) = mpsc::channel();
        thread::spawn(move || {
            let read_settings = || {
                let bytes = read_limited(&config, MAX_CONFIG_BYTES)
                    .map_err(|error| format!("{}: {error}", config.display()))?;
                String::from_utf8(bytes).map_err(|error| format!("{}: {error}", config.display()))
            };
            let read = || {
                let text = read_settings()?;
                LiveSnapshot::read(&config, &text, select)
            };
            let file_stamp = |path: &Path| {
                std::fs::metadata(path)
                    .ok()
                    .map(|m| (m.len(), m.modified().ok()))
            };
            let snapshot_stamps = |snap: &Result<LiveSnapshot, String>| {
                let mut stamps = vec![file_stamp(&config)];
                if let Ok(live) = snap
                    && let Some(snapshot) = &live.layout
                {
                    let mut cur: &Snapshot = snapshot;
                    loop {
                        match cur {
                            Snapshot::File { path, .. } => {
                                stamps.push(file_stamp(path));
                                break;
                            }
                            Snapshot::Mapped { source, map } => {
                                if let MapSource::File { path, .. } = map {
                                    stamps.push(file_stamp(path));
                                }
                                cur = source;
                            }
                            Snapshot::Registered { source, .. }
                            | Snapshot::LegacyDefaults { source, .. } => {
                                cur = source;
                            }
                        }
                    }
                }
                stamps
            };
            let mut last = Ok(initial);
            let mut last_stamps = snapshot_stamps(&last);
            loop {
                let request = match requests.recv_timeout(Duration::from_millis(300)) {
                    Ok(request) => request,
                    Err(mpsc::RecvTimeoutError::Timeout) => UpdateRequest::Poll,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };

                if matches!(request, UpdateRequest::Next | UpdateRequest::Select(_)) {
                    let update = match read_settings()
                        .and_then(|text| switch_registration(&config, &text, select, request))
                    {
                        Ok(Some((snapshot, planes))) => {
                            last = Ok(snapshot);
                            last_stamps = snapshot_stamps(&last);
                            Ok(planes)
                        }
                        Ok(None) => {
                            continue;
                        }
                        Err(error) => {
                            eprintln!("Kikyo2 layout switch: {error}");
                            Err(error)
                        }
                    };
                    if tx.send(update).is_err() {
                        break;
                    }
                    wake();
                    continue;
                }
                if matches!(request, UpdateRequest::Poll) && snapshot_stamps(&last) == last_stamps {
                    continue;
                }
                let next = read();
                if matches!(request, UpdateRequest::Poll) && next == last {
                    last_stamps = snapshot_stamps(&last);
                    continue;
                }
                let update = match &next {
                    Ok(snapshot) => snapshot.compile(),
                    Err(error) => Err(error.clone()),
                };
                if read() != next {
                    continue;
                }
                last = next;
                last_stamps = snapshot_stamps(&last);
                if let Err(error) = &update {
                    eprintln!("Kikyo2 layout reload: {error}");
                }
                if tx.send(update).is_err() {
                    break;
                }
                wake();
            }
        });
        Self {
            requests: send_request,
            ready,
        }
    }

    #[cfg(windows)]
    pub(crate) fn tray_sender(&self) -> mpsc::Sender<UpdateRequest> {
        self.requests.clone()
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn request_reload(&self) {
        let _ = self.requests.send(UpdateRequest::Reload);
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn request_select(&self, id: String) {
        let _ = self.requests.send(UpdateRequest::Select(id));
    }

    pub(crate) fn request_next(&self) {
        let _ = self.requests.send(UpdateRequest::Next);
    }

    pub(crate) fn latest(&self) -> Option<Result<LiveUpdate, String>> {
        let mut latest = None;
        for update in self.ready.try_iter() {
            // A failed request cannot supersede an accepted switch.
            if update.is_ok() || !matches!(latest, Some(Ok(_))) {
                latest = Some(update);
            }
        }
        latest
    }
}

fn switch_registration(
    config: &Path,
    original: &str,
    select: LiveSelector,
    request: UpdateRequest,
) -> Result<Option<(LiveSnapshot, LiveUpdate)>, String> {
    let (selection, _) =
        select(original).map_err(|error| format!("{}: {error}", config.display()))?;
    let target = match request {
        UpdateRequest::Next if selection.layouts.len() > 1 => {
            let active = selection
                .layouts
                .iter()
                .position(|layout| layout.active)
                .unwrap();
            selection
                .layouts
                .get((active + 1) % selection.layouts.len())
        }
        UpdateRequest::Select(id) => selection.layouts.iter().find(|layout| layout.id == id),
        _ => None,
    };
    let Some(target) = target.filter(|layout| !layout.active) else {
        return Ok(None);
    };
    let next_id = &target.id;
    let line_index = selection
        .active_line
        .checked_sub(1)
        .ok_or_else(|| format!("{}: active layout line is invalid", config.display()))?;
    let start: usize = original
        .split_inclusive('\n')
        .take(line_index)
        .map(str::len)
        .sum();
    let line = original[start..]
        .lines()
        .next()
        .ok_or_else(|| format!("{}: active layout line is missing", config.display()))?;
    let (_, value) = line
        .split_once('=')
        .ok_or_else(|| format!("{}: active layout line has no '='", config.display()))?;
    let value_start = start + line.len() - value.trim_start().len();
    let mut updated = original.to_owned();
    updated.replace_range(value_start..value_start + value.trim().len(), next_id);

    let snapshot = LiveSnapshot::read(config, &updated, select)?;
    let planes = snapshot.compile()?;
    save_selection(config, original, &updated)
        .map_err(|error| format!("{}: {error}", config.display()))?;
    eprintln!("Kikyo2 active layout: {next_id}");
    Ok(Some((snapshot, planes)))
}

pub(crate) fn distributed_layout(filename: &str) -> Result<PathBuf, String> {
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = executable
        .parent()
        .ok_or("実行ファイルの場所を取得できません")?;
    let candidates = [
        dir.join("layout"),
        dir.join("../Resources/layout"),
        dir.join("../../layout"),
        dir.join("../../../layout"),
    ];
    candidates
        .into_iter()
        .map(|dir| dir.join(filename))
        .find_map(|path| path.canonicalize().ok().filter(|path| path.is_file()))
        .ok_or_else(|| format!("配布ファイルが見つかりません。layout/{filename}"))
}

pub(crate) fn save_selection(config: &Path, original: &str, updated: &str) -> std::io::Result<()> {
    save_file(config, original.as_bytes(), updated.as_bytes())
}

pub(crate) const MAX_CONFIG_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) fn read_limited(path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    if let Ok(meta) = file.metadata()
        && meta.len() > max_bytes
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("file exceeds maximum size of {max_bytes} bytes"),
        ));
    }
    let mut buf = Vec::new();
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited.read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("file exceeds maximum size of {max_bytes} bytes"),
        ));
    }
    Ok(buf)
}

pub(crate) fn save_file(config: &Path, original: &[u8], updated: &[u8]) -> std::io::Result<()> {
    use std::fs;
    use std::io::{self, Write};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    let target = config.canonicalize()?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = target.with_file_name(format!(
        ".kikyo2-{}-{}-{seq}.tmp",
        std::process::id(),
        now.as_nanos()
    ));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let written = file.write_all(updated).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| {
        if fs::read(config)? != original || config.canonicalize()? != target {
            return Err(io::Error::other("file changed since it was read"));
        }
        fs::rename(&temp, target)
    });
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use kikyo_core::legacy::KeySpec;
    use kikyo_core::{Context, Engine, Input};

    const CELLS: &str = "[ローマ字シフト無し]\na,b,c\n<1>\n,x,y\n";
    const A: &str = "[桔梗設定]\ntiming.mode=fixed\ntiming.max_skew_ms=25\ntiming.min_overlap_ms=5\ncharacter.continuous=true\n";
    const B: &str = "[桔梗設定]\ntiming.mode=overlap\ntiming.overlap_min_percent=90\n";
    const ACTIVE: Context = Context {
        enabled: true,
        generation: 0,
    };

    fn snapshot(path: &str, directives: &str) -> Snapshot {
        Snapshot::File {
            path: PathBuf::from(path),
            bytes: format!("{CELLS}{directives}").into_bytes(),
        }
    }

    #[test]
    fn extended_thumb_chords_can_be_configured_before_cells_are_filled() {
        let map = new_jis_106();
        let space = map.key_named("space").unwrap();
        let one = map.key_named("1").unwrap();
        for mode in ["chord", "continuous"] {
            for (row, expected) in [(",,", 'a'), ("z,,", 'z')] {
                let selection = snapshot(
                    "extended.kky",
                    &format!(
                        "[拡張親指シフト1]\n{row}\n{A}thumb.ext1.key=space\nthumb.ext1.mode={mode}\nthumb.ext1.tap=native\n"
                    ),
                );
                let report = selection.inspect().unwrap();
                assert_eq!(report["thumbPlanes"], json!(["ext1"]));
                assert_eq!(report["thumb"]["ext1"]["value"]["mode"], mode);
                let tuning = selection.compile().unwrap();
                let mut engine = Engine::new(tuning.base, tuning.timing, ACTIVE);
                let mut output = Vec::new();
                for (ms, event) in [
                    (0, Input::Down(space)),
                    (5, Input::Down(one)),
                    (12, Input::Clock),
                    (15, Input::Up(one)),
                    (20, Input::Up(space)),
                    (100, Input::Down(space)),
                    (120, Input::Up(space)),
                    (150, Input::Clock),
                ] {
                    for decision in engine.step(ms * 1000, ACTIVE, event).unwrap().decisions {
                        let Cell::Sequence(strokes) =
                            &engine.layout().definition(decision.definition).action
                        else {
                            panic!("expected a key sequence");
                        };
                        output.extend(strokes.iter().map(|stroke| stroke.key.clone()));
                    }
                }
                let tap = KeySpec::Scancode(0x39, false);
                if row == ",," {
                    assert_eq!(output, [KeySpec::Char(expected), tap.clone(), tap]);
                } else {
                    assert_eq!(output, [KeySpec::Char(expected), tap]);
                }
            }
        }
    }

    #[test]
    fn switching_profiles_changes_threshold_and_reuse_with_the_table() {
        let alpha = snapshot("a.kky", A);
        let beta = snapshot("b.KKY", B);
        let legacy = snapshot("c.yab", A);
        assert_eq!(
            legacy.compile().unwrap().timing,
            Timing::Lead {
                maximum_percent: 50
            }
        );
        let initial = alpha.compile().unwrap();
        let mut engine = Engine::new(initial.base, initial.timing, ACTIVE);
        let map = new_jis_106();
        let input = |key| map.key_named(key).unwrap();
        let one = input("1");
        let two = input("2");
        let three = input("3");
        for (offset, selection, expected) in [
            (0, &alpha, "xxy"),
            (200, &beta, "abxc"),
            // The first pair meets the lead threshold exactly: 7 ms out of 14 ms.
            (400, &legacy, "xxc"),
            (600, &alpha, "xxy"),
        ] {
            let planes = selection.compile().unwrap();
            engine.replace_layout(planes.base, planes.timing);
            let mut output = String::new();
            for (ms, event) in [
                (0, Input::Down(one)),
                (7, Input::Down(two)),
                (12, Input::Clock),
                (14, Input::Up(one)),
                (45, Input::Up(two)),
                (60, Input::Down(one)),
                (67, Input::Down(two)),
                (72, Input::Clock),
                (75, Input::Up(two)),
                (100, Input::Down(three)),
                (105, Input::Clock),
                (108, Input::Up(three)),
                (120, Input::Up(one)),
            ] {
                for decision in engine
                    .step((offset + ms) * 1000, ACTIVE, event)
                    .unwrap()
                    .decisions
                {
                    if let Cell::Sequence(strokes) =
                        &engine.layout().definition(decision.definition).action
                    {
                        for stroke in strokes {
                            if let KeySpec::Char(c) = stroke.key {
                                output.push(c);
                            }
                        }
                    }
                }
            }
            assert_eq!(output, expected);
        }
    }

    #[test]
    fn invalid_profile_has_location_and_cannot_replace_active_layout() {
        for (directives, expected_line) in [
            ("[桔梗設定]\nunknown=2", 6),
            ("[桔梗設定]\nthumb.left.key=space", 6),
            ("[桔梗設定]\ntiming.mode=fixed", 6),
            (
                "[桔梗設定]\ntiming.mode=lead\ntiming.lead_max_percent=101",
                7,
            ),
            (
                "[桔梗設定]\ncharacter.continuous=true\ncharacter.continuous=false",
                7,
            ),
        ] {
            let result = snapshot("bad.kky", directives).compile();
            assert!(
                matches!(result, Err(error) if error.starts_with(&format!("bad.kky: {expected_line}:")))
            );
        }
        let good = snapshot("good.kky", A).compile().unwrap();
        let mut engine = Engine::new(good.base, good.timing, ACTIVE);
        let one = new_jis_106().key_named("1").unwrap();
        assert!(engine.step(0, ACTIVE, Input::Down(one)).unwrap().intercept);
        assert!(
            snapshot("broken.kky", "[桔梗設定]\nunknown=9")
                .compile()
                .is_err()
        );
        assert_eq!(
            engine
                .step(7_000, ACTIVE, Input::Up(one))
                .unwrap()
                .decisions
                .len(),
            1
        );
    }

    #[test]
    fn layout_path_is_relative_to_settings_and_exclusive_with_named_profile() {
        let mut selection = Selection::default();
        assert_eq!(selection.parse("layout", "relative.kky"), Ok(true));
        assert!(selection.parse("profile", "shingeta").is_err());
        let result = selection.read(Some(Path::new("directory/settings.ini")));
        assert!(
            matches!(result, Err(path) if path.contains("relative.kky") && path.contains("directory"))
        );
    }

    #[test]
    fn watcher_reads_updates_and_reports_invalid_reloads() {
        struct TestFiles(PathBuf);
        impl Drop for TestFiles {
            fn drop(&mut self) {
                for name in ["settings.ini", "first.kky", "second.kky", "custom.txt"] {
                    let _ = std::fs::remove_file(self.0.join(name));
                }
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let files = TestFiles(
            std::env::temp_dir().join(format!("kikyo2-profile-{}-{unique}", std::process::id())),
        );
        std::fs::create_dir(&files.0).unwrap();
        let config = files.0.join("settings.ini");
        let first = files.0.join("first.kky");
        let second = files.0.join("second.kky");
        fn select(text: &str) -> Result<Selection, Box<dyn std::error::Error>> {
            Ok(Selection::settings(text)?.0)
        }
        std::fs::write(&config, "layout=first.kky").unwrap();
        std::fs::write(&first, format!("{CELLS}{A}")).unwrap();
        std::fs::write(&second, format!("{CELLS}{B}")).unwrap();
        let initial = select("layout=first.kky")
            .unwrap()
            .read(Some(&config))
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let updates = Updates::watch(
            config.clone(),
            LiveSnapshot {
                layout: Some(initial),
                layout_label: "first.kky".into(),
                options: LiveIme::Auto.into(),
            },
            |text| Ok((select(text)?, LiveIme::Auto.into())),
            move || {
                let _ = tx.send(());
            },
        );
        let next = || {
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            updates.latest().unwrap().map(|update| update.planes)
        };
        updates.request_reload();
        assert_eq!(
            next().unwrap().timing,
            Timing::Fixed {
                max_skew: 25_000,
                min_overlap: 5_000
            }
        );

        std::fs::write(&config, "").unwrap();
        assert!(!next().unwrap().active);

        let custom = files.0.join("custom.txt");
        std::fs::write(&custom, "Name: different\n0,0,0x1E,1\n").unwrap();
        std::fs::write(&config, "layout=first.kky\nkeymap=custom.txt").unwrap();
        let planes = next().unwrap();
        assert!(planes.character_keys.contains(&physical_key(0x1e, false)));
        assert!(!planes.character_keys.contains(&physical_key(0x02, false)));

        std::fs::write(&custom, "Name: changed\n0,0,0x30,1\n").unwrap();
        let planes = next().unwrap();
        assert!(planes.character_keys.contains(&physical_key(0x30, false)));

        std::fs::write(&custom, "invalid map").unwrap();
        assert!(matches!(next(), Err(error) if error.contains("custom.txt")));
        std::fs::write(&config, "layout=second.kky").unwrap();
        assert_eq!(
            next().unwrap().timing,
            Timing::Overlap {
                minimum_percent: 90
            }
        );
        std::fs::write(&second, "[桔梗設定]\nunknown=2").unwrap();
        assert!(matches!(next(), Err(error) if error.contains("second.kky")));
        updates.request_reload();
        assert!(matches!(next(), Err(error) if error.contains("second.kky")));
        std::fs::write(&second, CELLS).unwrap();
        assert_eq!(next().unwrap().timing, DEFAULT_TIMING);

        let registry = |id| {
            format!(
                "active-layout={id}\n[layout.defaults]\nlayout=second.kky\n[layout.tuned]\nlayout=second.kky\noverride.timing.mode=lead\noverride.timing.lead_max_percent=70\n"
            )
        };
        std::fs::write(&config, registry("tuned")).unwrap();
        assert_eq!(
            next().unwrap().timing,
            Timing::Lead {
                maximum_percent: 70
            }
        );
        std::fs::write(&config, registry("absent")).unwrap();
        assert!(matches!(next(), Err(error) if error.contains("active-layout")));
        std::fs::write(&config, registry("defaults")).unwrap();
        assert_eq!(next().unwrap().timing, DEFAULT_TIMING);

        let ordered = concat!(
            "\u{feff}# keep comment\r\n  active-layout = z-first  \r\n",
            "[layout.z-first]\r\nlayout=second.kky\r\ndisplay-name=普段用 = 新下駄\r\n",
            "[layout.a-second]\r\nlayout=second.kky\r\n",
            "override.timing.mode=lead\r\noverride.timing.lead_max_percent=70\r\n",
            "[layout.m-last]\r\nlayout=first.kky",
        );
        std::fs::write(&config, ordered).unwrap();
        std::fs::write(&first, "[桔梗設定]\nunknown=2").unwrap();
        assert_eq!(next().unwrap().timing, DEFAULT_TIMING);

        updates.request_next();
        assert_eq!(
            next().unwrap().timing,
            Timing::Lead {
                maximum_percent: 70
            }
        );
        let second_active = ordered.replacen("= z-first", "= a-second", 1);
        assert_eq!(std::fs::read_to_string(&config).unwrap(), second_active);
        assert_eq!(
            tray_layouts(&config)
                .into_iter()
                .map(|layout| (layout.id, layout.label, layout.active))
                .collect::<Vec<_>>(),
            [
                ("z-first".into(), "普段用 = 新下駄".into(), false),
                ("a-second".into(), "second.kky".into(), true),
                ("m-last".into(), "first.kky".into(), false),
            ]
        );
        updates.request_select("m-last".into());
        assert!(matches!(next(), Err(error) if error.contains("first.kky")));
        assert_eq!(std::fs::read_to_string(&config).unwrap(), second_active);

        updates.request_next();
        assert!(matches!(next(), Err(error) if error.contains("first.kky")));
        assert_eq!(std::fs::read_to_string(&config).unwrap(), second_active);

        std::fs::write(&first, format!("{CELLS}{B}")).unwrap();
        updates.request_select("z-first".into());
        assert_eq!(next().unwrap().timing, DEFAULT_TIMING);
        updates.request_select("m-last".into());
        assert_eq!(
            next().unwrap().timing,
            Timing::Overlap {
                minimum_percent: 90
            }
        );
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            ordered.replacen("= z-first", "= m-last", 1)
        );
        updates.request_next();
        assert_eq!(next().unwrap().timing, DEFAULT_TIMING);
        assert_eq!(std::fs::read_to_string(&config).unwrap(), ordered);
    }

    #[test]
    fn layout_registration_overrides_file_settings_by_group_and_keeps_file_immutable() {
        let text = "ime=always\nactive-layout=custom\n[layout.custom]\nlayout=demo.kky\noverride.timing.mode=lead\noverride.timing.lead_max_percent=44\noverride.character.continuous=false\noverride.thumb.left.key=none";
        let (selection, platform) = Selection::settings(text).unwrap();
        assert_eq!((platform[0].0, platform[0].1), ("ime", "always"));
        let (id, overrides) = selection.registration.unwrap();
        let content = concat!(
            "[ローマ字シフト無し]\na,b,c\n<1>\n,x,y\n[ローマ字左親指シフト]\nz\n",
            "[桔梗設定]\ntiming.mode=overlap\ntiming.overlap_min_percent=90\n",
            "character.continuous=true\ncharacter.repeat_assigned=false\n",
            "thumb.left.key=space\nthumb.left.mode=held\n",
        );
        let registered = Snapshot::Registered {
            source: Box::new(Snapshot::File {
                path: "demo.kky".into(),
                bytes: content.as_bytes().to_vec(),
            }),
            id,
            overrides,
            settings: "settings.ini".into(),
        };
        let (legacy, _) = Selection::settings(
            "legacy-default.character.repeat_unassigned=false\nlegacy-default.thumb.ext1.key=extended1\nlegacy-default.thumb.ext1.mode=held",
        ).unwrap();
        let registered = Snapshot::LegacyDefaults {
            source: Box::new(registered),
            options: legacy.legacy_defaults,
            settings: "settings.ini".into(),
        };
        let report = registered.inspect().unwrap();
        assert_eq!(report["registration"], "custom");
        assert_eq!(
            report["timing"],
            setting(
                json!({"mode":"lead","lead_max_percent":44}),
                "registration",
                Some(Path::new("settings.ini"))
            )
        );
        assert_eq!(report["character"]["continuous"]["value"], false);
        assert_eq!(
            report["character"]["repeat_assigned"]["source"]["kind"],
            "layout"
        );
        assert_eq!(
            report["character"]["repeat_unassigned"]["source"]["kind"],
            "legacy-default"
        );
        assert_eq!(report["thumb"]["left"]["value"]["key"], "none");
        assert_eq!(report["thumbPlanes"], json!(["left"]));
        assert_eq!(report["thumb"]["left"]["source"]["kind"], "registration");
        assert_eq!(
            report["thumb"]["ext1"]["unavailable"]["reason"],
            "missing-plane"
        );
        assert_eq!(report["thumb"]["right"]["source"]["kind"], "default");
        assert_eq!(
            Selection::settings("profile=naginata-horizontal")
                .unwrap()
                .0
                .read(None)
                .unwrap()
                .inspect()
                .unwrap()["thumb"]["left"]["value"]["key"],
            "space"
        );
        let tuning = registered.compile().unwrap();
        assert_eq!(
            tuning.timing,
            Timing::Lead {
                maximum_percent: 44
            }
        );
        assert!(!tuning.repeat_assigned);
        assert!(tuning.thumbs.is_empty());
        let Snapshot::LegacyDefaults { source, .. } = registered else {
            unreachable!()
        };
        let Snapshot::Registered { source, .. } = *source else {
            unreachable!()
        };
        let original = source.compile().unwrap();
        let report = source.inspect().unwrap();
        assert_eq!(report["timing"]["source"]["kind"], "layout");
        assert_eq!(report["timing"]["value"]["overlap_min_percent"], 90);
        assert_eq!(report["thumb"]["left"]["value"]["mode"], "held");
        assert_eq!(
            original.timing,
            Timing::Overlap {
                minimum_percent: 90
            }
        );
        assert_eq!(original.thumbs.len(), 1);
        assert!(tuning.base.definition(3).continuous.is_empty());
        assert_eq!(original.base.definition(3).continuous.len(), 1);
    }

    #[test]
    fn registration_errors_identify_the_setting_and_missing_ids() {
        for (text, expected) in [
            ("[layout.a]\nprofile=shingeta", "1:1: active-layout"),
            (
                "active-layout=a\n[layout.b]\nprofile=shingeta",
                "1:1: active-layout",
            ),
            (
                "active-layout=a\nlayout=file.kky\n[layout.a]\nprofile=shingeta",
                "1:1: active-layout",
            ),
            (
                "active-layout=a\n[layout.a]\nprofile=shingeta\n[layout.a]\nprofile=shingeta",
                "4:1: duplicate",
            ),
            (
                "active-layout=a\n[layout.a]\nprofile=shingeta\noverride.timing.mode=fixed",
                "4:10:",
            ),
            (
                "active-layout=a\n[layout.a]\nprofile=shingeta\noverride.character.continuous=invalid",
                "4:10:",
            ),
        ] {
            assert!(
                matches!(Selection::settings(text), Err(error) if error.starts_with(expected)),
                "{text}"
            );
        }
    }
}
