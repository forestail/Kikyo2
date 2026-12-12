use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use kikyo_core::legacy::{
    Cell, Document, KeySpec, KeyStroke, Location, Modifiers, ProfileOptions, ThumbChord, ThumbMode,
    ThumbTap, new_jis_106, physical_key,
};
use kikyo_core::{Key, Layout, Timing};
use serde_json::{Value, json};

const DEFAULT_TIMING: Timing = Timing::Fixed {
    max_skew: 25_000,
    min_overlap: 5_000,
};

pub(crate) struct Planes {
    pub base: Layout<Cell>,
    pub thumbs: Vec<Thumb>,
    pub timing: Timing,
    pub repeat_assigned: bool,
    pub repeat_unassigned: bool,
    pub character_keys: std::collections::BTreeSet<Key>,
    pub virtual_thumbs: std::collections::BTreeSet<Key>,
    #[cfg(windows)]
    pub uses_kana: bool,
}

pub(crate) struct Thumb {
    pub key: Key,
    pub mode: ThumbMode,
    pub tap: Option<Key>,
    pub repeat: bool,
    pub plane: Option<Layout<Cell>>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Selection {
    builtin: Option<Profile>,
    file: Option<PathBuf>,
    registration: Option<(String, ProfileOptions)>,
    legacy_defaults: ProfileOptions,
}

type Setting<'a> = (&'a str, &'a str, Location);

struct Registration<'a> {
    header: Location,
    selection: Selection,
    overrides: Vec<Setting<'a>>,
}

impl Selection {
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
                } else if !entry.selection.parse(key, value).map_err(invalid)? {
                    return Err(invalid(
                        "expected profile, layout or override.* in a layout registration",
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
        let mut selected = Self::default();
        for (id, mut entry) in registrations {
            if entry.selection.builtin.is_none() && entry.selection.file.is_none() {
                return Err(format!(
                    "{}:{}: [layout.{id}] needs a profile or layout",
                    entry.header.line, entry.header.column
                ));
            }
            let overrides =
                ProfileOptions::from_entries(entry.overrides).map_err(|error| error.to_string())?;
            if id == active_id {
                entry.selection.registration = Some((id.to_owned(), overrides));
                selected = entry.selection;
            }
        }
        selected.legacy_defaults = direct.legacy_defaults;
        Ok((selected, platform))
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
            let bytes =
                std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
            Snapshot::File { path, bytes }
        } else {
            Snapshot::Builtin(self.builtin.unwrap_or(Profile::Shingeta))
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
pub(crate) enum Snapshot {
    Builtin(Profile),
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
    pub(crate) fn compile(&self) -> Result<Planes, String> {
        self.compile_with(None, None, None)
    }

    pub(crate) fn inspect(&self) -> Result<Value, String> {
        let mut report = json!({
            "registration": null,
            "thumb": {
                "left": setting(json!({"key":"none"}), "default", None),
                "right": setting(json!({"key":"none"}), "default", None),
                "ext1": setting(json!({"key":"none"}), "default", None),
                "ext2": setting(json!({"key":"none"}), "default", None)
            }
        });
        self.compile_with(None, None, Some(&mut report))?;
        Ok(report)
    }

    fn compile_with(
        &self,
        registration: Option<(&ProfileOptions, &Path)>,
        legacy: Option<(&ProfileOptions, &Path)>,
        mut report: Option<&mut Value>,
    ) -> Result<Planes, String> {
        let (path, bytes, builtin) = match self {
            Self::Builtin(profile) => (Path::new("bundled.kky"), profile.data(), Some(*profile)),
            Self::File { path, bytes } => (path.as_path(), bytes.as_slice(), None),
            Self::Registered {
                source,
                id,
                overrides,
                settings,
            } => {
                if let Some(report) = report.as_deref_mut() {
                    report["registration"] = json!(id);
                }
                return source.compile_with(Some((overrides, settings)), legacy, report);
            }
            Self::LegacyDefaults {
                source,
                options,
                settings,
            } => return source.compile_with(registration, Some((options, settings)), report),
        };
        let map = new_jis_106();
        let document = Document::from_named_bytes(path, bytes, &map)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let sources = [
            registration.map(|(options, path)| (options, "registration", Some(path))),
            Some((
                &document.profile,
                "layout",
                builtin.is_none().then_some(path),
            )),
            legacy.map(|(options, path)| (options, "legacy-default", Some(path))),
        ];
        let options = sources
            .iter()
            .rev()
            .flatten()
            .fold(ProfileOptions::default(), |options, (overrides, _, _)| {
                options.with_overrides(overrides)
            });
        let uses_kana = match builtin {
            Some(profile) => profile == Profile::ShingetaKana,
            None => {
                document.section("ローマ字シフト無し").is_none()
                    && document.section("かなシフト無し").is_some()
            }
        };
        let has_thumb = builtin.is_some_and(Profile::naginata);
        let continuous = options.continuous.unwrap_or(has_thumb);
        let timing = options.timing.unwrap_or(DEFAULT_TIMING);
        let repeat_assigned = options.repeat_assigned.unwrap_or(true);
        let repeat_unassigned = options.repeat_unassigned.unwrap_or(true);
        let source = |defined: &dyn Fn(&ProfileOptions) -> bool| {
            sources
                .iter()
                .flatten()
                .find(|(options, _, _)| defined(options))
                .map_or(("default", None), |&(_, kind, path)| (kind, path))
        };
        if let Some(report) = report.as_deref_mut() {
            report["layout"] = match builtin {
                Some(profile) => json!({"profile": profile.name()}),
                None => json!({"path": path.to_string_lossy()}),
            };
            report["timing"] = sourced(timing_value(timing), source(&|p| p.timing.is_some()));
            report["character"] = json!({
                "continuous": sourced(json!(continuous), source(&|p| p.continuous.is_some())),
                "repeat_assigned": sourced(json!(repeat_assigned), source(&|p| p.repeat_assigned.is_some())),
                "repeat_unassigned": sourced(json!(repeat_unassigned), source(&|p| p.repeat_unassigned.is_some()))
            });
        }
        let section = if uses_kana {
            "かなシフト無し"
        } else {
            "ローマ字シフト無し"
        };
        let compile = |section| {
            document
                .compile(section, &map, continuous)
                .map(|compiled| compiled.layout)
                .map_err(|error| format!("{}: {error}", path.display()))
        };
        let mut base = compile(section)?;
        let mut thumbs: Vec<Thumb> = Vec::new();
        let mut chord_thumbs = Vec::new();
        let mut virtual_thumbs = std::collections::BTreeSet::new();
        let space = physical_key(0x39, false);
        if has_thumb && !options.thumbs.iter().any(|thumb| thumb.slot == "left") {
            if let Some(report) = report.as_deref_mut() {
                report["thumb"]["left"] = setting(
                    json!({"key":"space", "mode":"held", "tap":"space", "repeat":false}),
                    "default",
                    None,
                );
            }
            thumbs.push(Thumb {
                key: space,
                mode: ThumbMode::Held,
                tap: Some(space),
                repeat: false,
                plane: Some(compile("ローマ字左親指シフト")?),
            });
        }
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
                            "mode": match thumb.mode { ThumbMode::Held => "held", ThumbMode::Prefix => "prefix", ThumbMode::Chord => "chord" },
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
            let prefix = if uses_kana { "かな" } else { "ローマ字" };
            let section = match thumb.slot {
                "left" => format!("{prefix}左親指シフト"),
                "right" => format!("{prefix}右親指シフト"),
                "ext1" => "拡張親指シフト1".into(),
                _ => "拡張親指シフト2".into(),
            };
            if inherited && document.section(&section).is_none() {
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
            })?;
            let key = virtual_source.or_else(|| map.key_named(&thumb.key));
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
            let key = key.ok_or_else(|| at("unknown or unsupported thumb key on the JIS map"))?;
            if virtual_source.is_some() {
                if thumb.tap == ThumbTap::Native {
                    return Err(at("an extended virtual thumb cannot use tap=native"));
                }
                #[cfg(target_os = "macos")]
                if !crate::macos::supports_virtual_thumb(key) {
                    if inherited {
                        describe_thumb(Some("unsupported-physical-source"));
                        continue;
                    }
                    return Err(at(
                        "this physical source is not supported for extended thumbs on macOS",
                    ));
                }
                virtual_thumbs.insert(key);
            }
            if thumbs.iter().any(|other| key == other.key)
                || chord_thumbs
                    .iter()
                    .any(|(other, _): &(ThumbChord, _)| key == other.key)
            {
                return Err(at("another thumb slot already uses this key"));
            }
            let plane = document
                .compile(
                    &section,
                    &map,
                    continuous && thumb.mode != ThumbMode::Prefix,
                )
                .map_err(|error| at(&format!("thumb plane [{section}]: {error}")))?
                .layout;
            let tap = match thumb.tap {
                ThumbTap::None => None,
                ThumbTap::Native => Some(key),
                ThumbTap::Space => Some(space),
            };
            describe_thumb(None);
            if thumb.mode == ThumbMode::Chord {
                let tap = tap.map_or(Cell::Suppress, |key| {
                    Cell::Sequence(vec![KeyStroke {
                        key: KeySpec::Scancode(key.0 & 0x7fff, key.0 & 0x8000 != 0),
                        mods: Modifiers::default(),
                    }])
                });
                chord_thumbs.push((
                    ThumbChord {
                        key,
                        plane,
                        tap,
                        repeat: thumb.repeat,
                    },
                    (origin, thumb.at),
                ));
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
        if !chord_thumbs.is_empty() {
            let (chords, locations): (Vec<_>, Vec<_>) = chord_thumbs.into_iter().unzip();
            let add_chords = |plane: &Layout<Cell>| {
                plane.with_thumb_chords(&chords).map_err(|key| {
                    let (origin, at) =
                        locations[chords.iter().position(|chord| chord.key == key).unwrap()];
                    format!(
                        "{}: {}:{}: thumb chord plane has no usable target",
                        origin.display(),
                        at.line,
                        at.column
                    )
                })
            };
            base = add_chords(&base)?;
            for thumb in thumbs
                .iter_mut()
                .filter(|thumb| thumb.mode == ThumbMode::Held)
            {
                thumb.plane = thumb.plane.as_ref().map(add_chords).transpose()?;
            }
        }
        Ok(Planes {
            base,
            thumbs,
            timing,
            repeat_assigned,
            repeat_unassigned,
            character_keys: map.matrix_keys().collect(),
            virtual_thumbs,
            #[cfg(windows)]
            uses_kana,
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
}

impl Profile {
    fn name(self) -> &'static str {
        match self {
            Self::Shingeta => "shingeta",
            Self::ShingetaKana => "shingeta-kana",
            Self::NaginataHorizontal => "naginata-horizontal",
            Self::NaginataVertical => "naginata-vertical",
        }
    }
    fn parse(name: &str) -> Option<Self> {
        match name {
            "shingeta" => Some(Self::Shingeta),
            "shingeta-kana" => Some(Self::ShingetaKana),
            "naginata-horizontal" => Some(Self::NaginataHorizontal),
            "naginata-vertical" => Some(Self::NaginataVertical),
            _ => None,
        }
    }

    fn data(self) -> &'static [u8] {
        match self {
            Self::Shingeta => include_bytes!("../../../layout/新下駄配列.kky"),
            Self::ShingetaKana => include_bytes!("../../../layout/新下駄配列かな.kky"),
            Self::NaginataHorizontal => {
                include_bytes!("../../../layout/薙刀式配列v17ベスト版(JIS横書き).kky")
            }
            Self::NaginataVertical => {
                include_bytes!("../../../layout/薙刀式配列v17ベスト版(JIS縦書き).kky")
            }
        }
    }

    fn naginata(self) -> bool {
        matches!(self, Self::NaginataHorizontal | Self::NaginataVertical)
    }
}

pub(crate) struct Updates {
    // A single queued request coalesces repeated menu actions. Dropping the sender stops the watcher.
    _reload: mpsc::SyncSender<()>,
    ready: Receiver<Result<Planes, String>>,
}

impl Updates {
    pub(crate) fn watch(
        config: PathBuf,
        initial: Snapshot,
        select: fn(&str) -> Result<Selection, Box<dyn std::error::Error>>,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let (reload, requests) = mpsc::sync_channel(1);
        let (tx, ready) = mpsc::channel();
        thread::spawn(move || {
            let read = || {
                let text = std::fs::read_to_string(&config)
                    .map_err(|error| format!("{}: {error}", config.display()))?;
                select(&text)
                    .map_err(|error| format!("{}: {error}", config.display()))?
                    .read(Some(&config))
            };
            let mut last = Ok(initial);
            loop {
                let forced = match requests.recv_timeout(Duration::from_millis(300)) {
                    Ok(()) => true,
                    Err(mpsc::RecvTimeoutError::Timeout) => false,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                let next = read();
                if !forced && next == last {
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
            _reload: reload,
            ready,
        }
    }

    #[cfg(any(windows, test))]
    pub(crate) fn request_reload(&self) {
        // A full queue already contains a request.
        let _ = self._reload.try_send(());
    }

    pub(crate) fn latest(&self) -> Option<Result<Planes, String>> {
        self.ready.try_iter().last()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use kikyo_core::legacy::KeySpec;
    use kikyo_core::{Context, Engine, Input};

    const CELLS: &str = "[ローマ字シフト無し]\na,b,c\n<1>\n,x,y\n";
    const A: &str = ";@kikyo2 version=1\n;@kikyo2 timing.mode=fixed\n;@kikyo2 timing.max_skew_ms=25\n;@kikyo2 timing.min_overlap_ms=5\n;@kikyo2 character.continuous=true\n";
    const B: &str = ";@kikyo2 version=1\n;@kikyo2 timing.mode=overlap\n;@kikyo2 timing.overlap_min_percent=90\n";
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
    fn switching_profiles_changes_threshold_and_reuse_with_the_table() {
        let alpha = snapshot("a.kky", A);
        let beta = snapshot("b.KKY", B);
        let legacy = snapshot("c.yab", A);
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
            (";@kikyo2 character.continuous=true", 5),
            (";@kikyo2 version=2", 5),
            (";@kikyo2 version=1\n;@kikyo2 thumb.left.key=space", 6),
            (";@kikyo2 version=1\n;@kikyo2 timing.mode=fixed", 6),
            (
                ";@kikyo2 version=1\n;@kikyo2 timing.mode=lead\n;@kikyo2 timing.lead_max_percent=101",
                7,
            ),
            (
                ";@kikyo2 version=1\n;@kikyo2 character.continuous=true\n;@kikyo2 character.continuous=false",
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
            snapshot("broken.kky", ";@kikyo2 version=9")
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
                for name in ["settings.ini", "first.kky", "second.kky"] {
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
        let updates = Updates::watch(config.clone(), initial, select, move || {
            let _ = tx.send(());
        });
        let next = || {
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            updates.latest().unwrap()
        };
        updates.request_reload();
        assert_eq!(
            next().unwrap().timing,
            Timing::Fixed {
                max_skew: 25_000,
                min_overlap: 5_000
            }
        );

        std::fs::write(&config, "layout=second.kky").unwrap();
        assert_eq!(
            next().unwrap().timing,
            Timing::Overlap {
                minimum_percent: 90
            }
        );
        std::fs::write(&second, ";@kikyo2 version=2").unwrap();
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
    }

    #[test]
    fn layout_registration_overrides_file_settings_by_group_and_keeps_file_immutable() {
        let text = "ime=always\nactive-layout=custom\n[layout.custom]\nlayout=demo.kky\noverride.timing.mode=lead\noverride.timing.lead_max_percent=44\noverride.character.continuous=false\noverride.thumb.left.key=none";
        let (selection, platform) = Selection::settings(text).unwrap();
        assert_eq!((platform[0].0, platform[0].1), ("ime", "always"));
        let (id, overrides) = selection.registration.unwrap();
        let content = concat!(
            "[ローマ字シフト無し]\na,b,c\n<1>\n,x,y\n[ローマ字左親指シフト]\nz\n",
            ";@kikyo2 version=1\n;@kikyo2 timing.mode=overlap\n;@kikyo2 timing.overlap_min_percent=90\n",
            ";@kikyo2 character.continuous=true\n;@kikyo2 character.repeat_assigned=false\n",
            ";@kikyo2 thumb.left.key=space\n;@kikyo2 thumb.left.mode=held\n",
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
        assert_eq!(report["thumb"]["left"]["source"]["kind"], "registration");
        assert_eq!(
            report["thumb"]["ext1"]["unavailable"]["reason"],
            "missing-plane"
        );
        assert_eq!(report["thumb"]["right"]["source"]["kind"], "default");
        assert_eq!(
            Snapshot::Builtin(Profile::NaginataHorizontal)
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
