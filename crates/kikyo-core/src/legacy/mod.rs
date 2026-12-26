//! Compatibility reader for Kikyo, やまぶき and 紅皿 layout files.

mod function_keys;
mod maps;
mod profile;
mod romaji_map;
mod token;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;

use crate::{Definition, Key, Layout};

pub use maps::{new_ax, new_jis_106, new_us_101};
pub use profile::{PROFILE_SECTION, ProfileOptions, ThumbMode, ThumbOption, ThumbTap};
pub use romaji_map::kana_to_romaji;

/// Legacy matrix position, zero based.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Position(pub u8, pub u8);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Location {
    pub line: usize,
    pub column: usize,
}

#[derive(Debug)]
pub enum ReadError {
    Io(std::io::Error),
    Encoding,
    Syntax(Location, String),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Encoding => f.write_str("invalid UTF-8, UTF-16 or Shift_JIS data"),
            Self::Syntax(at, message) => write!(f, "{}:{}: {message}", at.line, at.column),
        }
    }
}

impl std::error::Error for ReadError {}

fn error(line: usize, column: usize, message: impl Into<String>) -> ReadError {
    ReadError::Syntax(Location { line, column }, message.into())
}

pub fn decode(raw: &[u8]) -> Result<Cow<'_, str>, ReadError> {
    if let Some((encoding, length)) = encoding_rs::Encoding::for_bom(raw) {
        return encoding
            .decode_without_bom_handling_and_without_replacement(&raw[length..])
            .ok_or(ReadError::Encoding);
    }
    if let Ok(text) = std::str::from_utf8(raw) {
        return Ok(Cow::Borrowed(text));
    }
    encoding_rs::SHIFT_JIS
        .decode_without_bom_handling_and_without_replacement(raw)
        .ok_or(ReadError::Encoding)
}

pub fn encode_edit(text: &str, original: &[u8]) -> Result<Vec<u8>, ReadError> {
    if original.starts_with(&[0xff, 0xfe]) || original.starts_with(&[0xfe, 0xff]) {
        let little_endian = original[0] == 0xff;
        let mut bytes = original[..2].to_vec();
        for unit in text.encode_utf16() {
            bytes.extend(if little_endian {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            });
        }
        return Ok(bytes);
    }
    if std::str::from_utf8(original).is_err() {
        let (bytes, _, errors) = encoding_rs::SHIFT_JIS.encode(text);
        return if errors {
            Err(ReadError::Encoding)
        } else {
            Ok(bytes.into_owned())
        };
    }
    let mut bytes = Vec::new();
    if original.starts_with(b"\xef\xbb\xbf") {
        bytes.extend(b"\xef\xbb\xbf");
    }
    bytes.extend(text.as_bytes());
    Ok(bytes)
}

/// Legacy Set 1 position, with bit 15 reserved for an extended input code.
pub const fn physical_key(scancode: u16, extended: bool) -> Key {
    Key(scancode | if extended { 0x8000 } else { 0 })
}

#[derive(Clone, Debug)]
pub struct KeyboardMap {
    pub name: String,
    positions: BTreeMap<Position, Key>,
    names: BTreeMap<String, Key>,
}

impl KeyboardMap {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            positions: BTreeMap::new(),
            names: BTreeMap::new(),
        }
    }

    fn add_key(&mut self, row: u8, col: u8, scancode: u16, name: &str) {
        self.positions
            .insert(Position(row, col), physical_key(scancode, false));
        self.add_free_key(scancode, name);
    }

    fn add_free_key(&mut self, scancode: u16, name: &str) {
        self.names
            .insert(name.to_owned(), physical_key(scancode, false));
    }

    pub fn key_at(&self, position: Position) -> Option<Key> {
        self.positions.get(&position).copied()
    }

    pub fn matrix_keys(&self) -> impl Iterator<Item = Key> + '_ {
        self.positions.values().copied()
    }

    pub fn key_named(&self, name: &str) -> Option<Key> {
        self.names.get(name).copied()
    }

    pub fn key_names(&self) -> impl Iterator<Item = &str> {
        self.names.keys().map(String::as_str)
    }

    pub fn matrix_entries(&self) -> Vec<(Position, Key, &str)> {
        self.positions
            .iter()
            .filter_map(|(&pos, &key)| {
                self.names
                    .iter()
                    .find(|&(_, &named_key)| named_key == key)
                    .map(|(name, _)| (pos, key, name.as_str()))
            })
            .collect()
    }

    pub fn free_entries(&self) -> Vec<(Key, &str)> {
        let matrix: BTreeSet<Key> = self.positions.values().copied().collect();
        self.names
            .iter()
            .filter(|(_, key)| !matrix.contains(key))
            .map(|(name, &key)| (key, name.as_str()))
            .collect()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ReadError> {
        let text = decode(bytes)?;
        let mut map = Self::new("Custom");
        let mut positions = BTreeSet::new();
        for (index, line) in text.lines().enumerate() {
            let line_number = index + 1;
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix("Name:") {
                map.name = name.trim().to_owned();
                continue;
            }
            let parts: Vec<_> = line.splitn(4, ',').map(str::trim).collect();
            let [row, col, scan, name] = parts.as_slice() else {
                return Err(error(line_number, 1, "expected row,col,scancode,name"));
            };
            let scan = scan
                .strip_prefix("0x")
                .or_else(|| scan.strip_prefix("0X"))
                .map_or_else(|| scan.parse(), |hex| u16::from_str_radix(hex, 16))
                .ok()
                .filter(|scan| (1..0x8000).contains(scan))
                .ok_or_else(|| error(line_number, 1, "invalid scancode"))?;
            if name.is_empty() || map.names.contains_key(*name) {
                return Err(error(line_number, 1, "empty or duplicate key name"));
            }
            match (row.parse::<u8>(), col.parse::<u8>()) {
                (Ok(row), Ok(col)) => {
                    if map.positions.contains_key(&Position(row, col)) || !positions.insert(scan) {
                        return Err(error(
                            line_number,
                            1,
                            "duplicate matrix position or scancode",
                        ));
                    }
                    map.add_key(row, col, scan, name);
                }
                _ if row.eq_ignore_ascii_case("x") && col.eq_ignore_ascii_case("x") => {
                    map.add_free_key(scan, name);
                }
                _ => return Err(error(line_number, 1, "invalid matrix position")),
            }
        }
        Ok(map)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
}

impl Modifiers {
    fn none() -> Self {
        Self::default()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum KeySpec {
    Char(char),
    Scancode(u16, bool),
    VirtualKey(u16),
    ImeOn,
    ImeOff,
    DirectString(String),
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct KeyStroke {
    pub key: KeySpec,
    pub mods: Modifiers,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Token {
    None,
    KeySequence(Vec<KeyStroke>),
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Cell {
    /// Empty field, 無 or xx. The legacy parser leaves this position undefined.
    Transparent,
    /// Explicit empty direct string. Consumes the matched input.
    Suppress,
    Sequence(Vec<KeyStroke>),
}

#[derive(Clone, Debug)]
pub struct LocatedCell {
    pub position: Position,
    pub location: Location,
    pub value: Cell,
}

#[derive(Debug, Default)]
pub struct Plane {
    pub modifiers: Vec<String>,
    prefix: Vec<Key>,
    pub header: Option<Location>,
    pub cells: Vec<LocatedCell>,
}

#[derive(Debug)]
pub struct Section {
    pub name: String,
    pub header: Location,
    pub planes: Vec<Plane>,
}

#[derive(Debug)]
pub struct FunctionSwap {
    pub from: Key,
    pub to: FunctionTarget,
    pub location: Location,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FunctionTarget {
    Key(Key),
    CapsLock,
    KanaLock,
    ImeOn,
    ImeOff,
}

#[derive(Debug, Default)]
pub struct Document {
    pub name: Option<String>,
    pub sections: Vec<Section>,
    pub function_swaps: Vec<FunctionSwap>,
    pub metadata: Vec<String>,
    pub profile: ProfileOptions,
    postfix: BTreeMap<Key, BTreeMap<char, char>>,
    postfix_locations: BTreeMap<Key, Location>,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct SequentialShifts {
    pub prefixes: Vec<PrefixPlane>,
    pub postfix: BTreeMap<Key, BTreeMap<char, char>>,
    pub kana: BTreeMap<char, Vec<KeyStroke>>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct PrefixPlane {
    pub path: Vec<Key>,
    pub cells: BTreeMap<Key, Cell>,
}

/// Output sequences the legacy compiler emits for individual hiragana, the long vowel mark, and Japanese punctuation.
pub fn kana_lookup_strokes(map: &KeyboardMap, kana_mode: bool) -> Vec<(char, Vec<KeyStroke>)> {
    let mode = if kana_mode {
        token::TokenParseMode::Kana
    } else {
        token::TokenParseMode::Romaji
    };
    let mut entries: Vec<_> = ('ぁ'..='ゖ')
        .chain(['ー', '、', '。'])
        .map(|kana| (kana, kana))
        // Romaji layouts also emit a hyphen (－) to enter ー through the IME.
        .chain((!kana_mode).then_some(('－', 'ー')))
        .filter_map(|(source, kana)| {
            match token::parse_token_with_mode(&source.to_string(), mode, map) {
                Token::KeySequence(strokes) if !strokes.is_empty() => Some((kana, strokes)),
                _ => None,
            }
        })
        .collect();
    entries.sort_by_key(|(_, strokes)| std::cmp::Reverse(strokes.len()));
    entries
}

fn prefix_keys(line: &str, map: &KeyboardMap, at: Location) -> Result<Vec<Key>, ReadError> {
    let invalid = || error(at.line, at.column, "invalid sequential shift key header");
    let mut rest = line;
    let mut keys = Vec::new();
    while !rest.is_empty() {
        let (name, tail) = rest
            .strip_prefix('{')
            .and_then(|s| s.split_once('}'))
            .ok_or_else(invalid)?;
        keys.push(map.key_named(name.trim()).ok_or_else(invalid)?);
        rest = tail.trim_start();
    }
    Ok(keys)
}

pub(super) fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

impl Document {
    pub fn section(&self, name: &str) -> Option<&Section> {
        let name = compact(name);
        self.sections
            .iter()
            .find(|section| compact(&section.name) == name)
    }

    /// Resolve one dedicated physical key for an extended thumb trigger.
    pub fn extended_thumb_source(
        &self,
        name: &str,
        at: Location,
    ) -> Result<Option<Key>, ReadError> {
        self.resolve_extended_thumb(name, at, true)
    }

    /// An inherited trigger may be unavailable in this layout.
    pub fn inherited_extended_thumb_source(
        &self,
        name: &str,
        at: Location,
    ) -> Result<Option<Key>, ReadError> {
        self.resolve_extended_thumb(name, at, false)
    }

    fn resolve_extended_thumb(
        &self,
        name: &str,
        at: Location,
        required: bool,
    ) -> Result<Option<Key>, ReadError> {
        let target = match name {
            "extended1" => Key(0x0201),
            "extended2" => Key(0x0202),
            "extended3" => Key(0x0203),
            "extended4" => Key(0x0204),
            _ => return Ok(None),
        };
        let mut outgoing = BTreeMap::new();
        for swap in &self.function_swaps {
            if outgoing.insert(swap.from, swap).is_some() {
                return Err(error(
                    swap.location.line,
                    swap.location.column,
                    "duplicate function-key source",
                ));
            }
        }
        let mut checked = BTreeSet::new();
        for &source in outgoing.keys() {
            let mut visited = BTreeSet::new();
            let mut cursor = source;
            while let Some(swap) = outgoing.get(&cursor).filter(|_| !checked.contains(&cursor)) {
                if !visited.insert(cursor) {
                    return Err(error(
                        swap.location.line,
                        swap.location.column,
                        "cyclic function-key assignment",
                    ));
                }
                let FunctionTarget::Key(next) = swap.to else {
                    break;
                };
                cursor = next;
            }
            checked.extend(visited);
        }
        if outgoing.contains_key(&target) {
            return Err(error(
                at.line,
                at.column,
                format!("{name} must be the final function-key destination"),
            ));
        }
        let mut cursor = target;
        loop {
            let mut incoming = outgoing
                .values()
                .filter(|swap| swap.to == FunctionTarget::Key(cursor));
            let Some(swap) = incoming.next() else { break };
            if incoming.next().is_some() {
                return Err(error(
                    at.line,
                    at.column,
                    format!("{name} has more than one function-key source"),
                ));
            }
            cursor = swap.from;
        }
        if (0x0201..=0x0204).contains(&cursor.0) {
            if !required {
                return Ok(None);
            }
            return Err(error(
                at.line,
                at.column,
                format!("{name} has no physical function-key source"),
            ));
        }
        Ok(Some(cursor))
    }

    pub fn load(path: impl AsRef<Path>, map: &KeyboardMap) -> Result<Self, ReadError> {
        let path = path.as_ref();
        let bytes = std::fs::read(path).map_err(ReadError::Io)?;
        Self::from_named_bytes(path, &bytes, map)
    }

    pub fn from_bytes(bytes: &[u8], map: &KeyboardMap) -> Result<Self, ReadError> {
        Self::parse(bytes, map, false)
    }

    pub fn from_named_bytes(
        path: &Path,
        bytes: &[u8],
        map: &KeyboardMap,
    ) -> Result<Self, ReadError> {
        let kky = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("kky"));
        Self::parse(bytes, map, kky)
    }

    fn parse(bytes: &[u8], map: &KeyboardMap, kky: bool) -> Result<Self, ReadError> {
        let content = decode(bytes)?;
        let mut doc = Self::default();
        let mut seen_profile = false;
        let mut in_profile = false;
        let mut directives = profile::Directives::default();
        let mut section = None;
        let mut row = 0;
        let mut postfix_key = None;
        for (index, raw) in content.lines().enumerate() {
            let line = raw.trim();
            let line_no = index + 1;
            let column = raw[..raw.len() - raw.trim_start().len()].chars().count() + 1;
            let at = Location {
                line: line_no,
                column,
            };
            if line.is_empty() {
                continue;
            }
            if let Some(comment) = line.strip_prefix(';') {
                let name = comment.trim_start_matches(';').trim();
                if !in_profile
                    && doc.name.is_none()
                    && !name.is_empty()
                    && !(kky && name.starts_with("@kikyo2"))
                {
                    doc.name = Some(name.to_owned());
                }
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                in_profile = kky && line == PROFILE_SECTION;
                if in_profile {
                    if seen_profile {
                        return Err(error(line_no, column, "duplicate section"));
                    }
                    seen_profile = true;
                    continue;
                }
                if name.trim().is_empty() {
                    return Err(error(line_no, column, "empty section name"));
                }
                let normalized = compact(name);
                if doc.sections.iter().any(|s| compact(&s.name) == normalized) {
                    return Err(error(line_no, column, "duplicate section"));
                }
                section = Some(doc.sections.len());
                doc.sections.push(Section {
                    name: name.to_owned(),
                    header: at,
                    planes: vec![Plane::default()],
                });
                row = 0;
                continue;
            }

            if in_profile {
                directives.push(line, at)?;
                continue;
            }
            let Some(current) = section.map(|id| &mut doc.sections[id]) else {
                // Some files store legacy metadata before the first section.
                doc.metadata.push(line.to_owned());
                continue;
            };
            match compact(&current.name).as_str() {
                "後置シフト" if kky => {
                    if line.starts_with('{') {
                        let keys = prefix_keys(line, map, at)?;
                        let [key] = keys.as_slice() else {
                            return Err(error(line_no, column, "expected one postfix key"));
                        };
                        if doc.postfix_locations.insert(*key, at).is_some() {
                            return Err(error(line_no, column, "duplicate postfix key"));
                        }
                        doc.postfix.insert(*key, BTreeMap::new());
                        postfix_key = Some(*key);
                    } else {
                        let key = postfix_key
                            .ok_or_else(|| error(line_no, column, "missing postfix key header"))?;
                        let kana = |s: &str| {
                            let mut chars = s.trim().chars();
                            chars.next().filter(|c| {
                                matches!(c, '\u{3041}'..='\u{3096}') && chars.next().is_none()
                            })
                        };
                        let (from, to) = line
                            .split_once(',')
                            .and_then(|(a, b)| Some((kana(a)?, kana(b)?)))
                            .ok_or_else(|| {
                                error(line_no, column, "expected two single hiragana characters")
                            })?;
                        if doc
                            .postfix
                            .get_mut(&key)
                            .unwrap()
                            .insert(from, to)
                            .is_some()
                        {
                            return Err(error(line_no, column, "duplicate postfix source kana"));
                        }
                    }
                    continue;
                }
                "配列" => {
                    doc.metadata.push(line.to_owned());
                    continue;
                }
                "機能キー" => {
                    let (from, to) = line
                        .split_once(',')
                        .map(|(from, to)| (compact(from), compact(to)))
                        .filter(|(from, to)| {
                            !from.is_empty() && !to.is_empty() && !to.contains(',')
                        })
                        .ok_or_else(|| {
                            error(line_no, column, "expected function-key source,target")
                        })?;
                    let Some(FunctionTarget::Key(from_key)) =
                        function_keys::parse_function_key_spec(&from)
                    else {
                        return Err(error(
                            line_no,
                            column,
                            format!("invalid function-key source {from}"),
                        ));
                    };
                    let to = function_keys::parse_function_key_spec(&to).ok_or_else(|| {
                        error(line_no, column, format!("invalid function-key target {to}"))
                    })?;
                    doc.function_swaps.push(FunctionSwap {
                        from: from_key,
                        to,
                        location: at,
                    });
                    continue;
                }
                _ => {}
            }
            if kky && line.starts_with('{') && (line.ends_with('}') || !line.contains(',')) {
                let prefix = prefix_keys(line, map, at)?;
                if current.planes.iter().any(|plane| plane.prefix == prefix) {
                    return Err(error(line_no, column, "duplicate prefix plane"));
                }
                current.planes.push(Plane {
                    prefix,
                    header: Some(at),
                    ..Plane::default()
                });
                row = 0;
                continue;
            }
            if line.starts_with('<') && (line.ends_with('>') || !line.contains(',')) {
                let modifiers =
                    tags(line).ok_or_else(|| error(line_no, column, "malformed chord tag"))?;
                if current
                    .planes
                    .iter()
                    .any(|plane| plane.modifiers == modifiers)
                {
                    return Err(error(line_no, column, "duplicate chord plane"));
                }
                current.planes.push(Plane {
                    modifiers,
                    header: Some(at),
                    cells: Vec::new(),
                    prefix: Vec::new(),
                });
                row = 0;
                continue;
            }
            let plane = current.planes.last_mut().unwrap();
            for (col, (offset, raw_cell)) in fields(line, at)?.into_iter().enumerate() {
                let location = Location {
                    line: line_no,
                    column: column + offset,
                };
                let position = Position(
                    u8::try_from(row).map_err(|_| error(line_no, column, "too many rows"))?,
                    u8::try_from(col).map_err(|_| error(line_no, column, "too many columns"))?,
                );
                let mode = token::parse_mode_for_section_name(&current.name);
                let value = match token::parse_token_with_mode(raw_cell.trim(), mode, map) {
                    Token::None if !plane.prefix.is_empty() && raw_cell.trim() == "無" => Cell::Suppress,
                    Token::None => Cell::Transparent,
                    Token::KeySequence(seq) if seq.iter().all(|stroke| {
                        matches!(&stroke.key, KeySpec::DirectString(s) if s.is_empty())
                    }) => Cell::Suppress,
                    Token::KeySequence(seq) => Cell::Sequence(seq),
                };
                plane.cells.push(LocatedCell {
                    position,
                    location,
                    value,
                });
            }
            row += 1;
        }
        doc.profile = directives.finish()?;
        Ok(doc)
    }

    /// Compile an active plane; thumb and small-finger layer selection is external.
    pub fn compile(
        &self,
        name: &str,
        map: &KeyboardMap,
        continuous: bool,
    ) -> Result<Compiled, ReadError> {
        let section = self
            .section(name)
            .ok_or_else(|| error(1, 1, format!("missing section [{name}]")))?;
        // Legacy shift keys can also appear on the cell side of a chord.
        let shift_keys: BTreeSet<_> = section
            .planes
            .iter()
            .flat_map(|plane| &plane.modifiers)
            .filter_map(|name| map.key_named(name))
            .collect();
        let mut definitions = Vec::new();
        let mut locations = Vec::new();
        let mut unmapped = Vec::new();
        for plane in &section.planes {
            if !plane.prefix.is_empty() {
                continue;
            }
            let mut modifiers = Vec::new();
            for name in &plane.modifiers {
                let at = plane.header.unwrap();
                let key = map
                    .key_named(name)
                    .ok_or_else(|| error(at.line, at.column, format!("unknown key <{name}>")))?;
                if modifiers.contains(&key) {
                    return Err(error(at.line, at.column, "repeated chord modifier"));
                }
                modifiers.push(key);
            }
            for cell in &plane.cells {
                if cell.value == Cell::Transparent {
                    continue;
                }
                let Some(key) = map.key_at(cell.position) else {
                    unmapped.push(cell.location);
                    continue;
                };
                if modifiers.contains(&key) {
                    // A matrix cell at a modifier's own position cannot be pressed twice.
                    continue;
                }
                let mut keys = modifiers.clone();
                keys.push(key);
                locations.push(cell.location);
                definitions.push(Definition {
                    keys,
                    continuous_thumb: None,
                    continuous: if continuous {
                        modifiers
                            .iter()
                            .copied()
                            .chain(
                                (!modifiers.is_empty() && shift_keys.contains(&key)).then_some(key),
                            )
                            .collect()
                    } else {
                        Vec::new()
                    },
                    priority: 0,
                    on_release: false,
                    repeat_on_hold: false,
                    action: cell.value.clone(),
                });
            }
        }
        let layout = Layout::build(definitions, true).expect("validated legacy keys");
        Ok(Compiled {
            layout,
            locations,
            unmapped,
        })
    }

    pub fn sequential_shifts(
        &self,
        name: &str,
        map: &KeyboardMap,
        base: &Layout<Cell>,
    ) -> Result<SequentialShifts, ReadError> {
        let base_keys: BTreeSet<Key> = base
            .legacy_definitions()
            .flat_map(|definition| definition.keys.into_iter())
            .collect();
        let mut result = SequentialShifts {
            postfix: self.postfix.clone(),
            ..SequentialShifts::default()
        };
        for section in &self.sections {
            for plane in section
                .planes
                .iter()
                .filter(|plane| !plane.prefix.is_empty())
            {
                let at = plane.header.unwrap();
                let fail = |message| error(at.line, at.column, message);
                if compact(&section.name) != compact(name) {
                    return Err(fail("prefix plane must be in the active base section"));
                }
                let (key, parent) = plane.prefix.split_last().unwrap();
                if parent.is_empty() {
                    if base_keys.contains(key) || result.postfix.contains_key(key) {
                        return Err(fail("prefix key conflicts with a base assignment"));
                    }
                } else {
                    let parent_plane = section
                        .planes
                        .iter()
                        .find(|candidate| candidate.prefix == parent)
                        .ok_or_else(|| fail("missing parent prefix plane"))?;
                    if parent_plane.cells.iter().any(|cell| {
                        cell.value != Cell::Transparent && map.key_at(cell.position) == Some(*key)
                    }) {
                        return Err(fail("prefix key conflicts with a parent plane assignment"));
                    }
                }
                result.prefixes.push(PrefixPlane {
                    path: plane.prefix.clone(),
                    cells: plane
                        .cells
                        .iter()
                        .filter(|cell| cell.value != Cell::Transparent)
                        .filter_map(|cell| Some((map.key_at(cell.position)?, cell.value.clone())))
                        .collect(),
                });
            }
        }
        for (&key, table) in &result.postfix {
            let at = self.postfix_locations[&key];
            if table.is_empty() || base_keys.contains(&key) {
                return Err(error(
                    at.line,
                    at.column,
                    "empty or conflicting postfix table",
                ));
            }
            for kana in table.keys().chain(table.values()) {
                if let Token::KeySequence(strokes) = token::parse_token_with_mode(
                    &kana.to_string(),
                    token::parse_mode_for_section_name(name),
                    map,
                ) && strokes.iter().all(|stroke| {
                    matches!(stroke.key, KeySpec::Scancode(..))
                        || matches!(stroke.key, KeySpec::Char(c) if c.is_ascii_alphabetic())
                }) {
                    result.kana.insert(*kana, strokes);
                } else {
                    return Err(error(at.line, at.column, "unsupported postfix kana"));
                }
            }
        }
        Ok(result)
    }
}

pub struct Compiled {
    pub layout: Layout<Cell>,
    /// Indexed by decision definition ID.
    pub locations: Vec<Location>,
    pub unmapped: Vec<Location>,
}

/// A legacy shifted table whose thumb is part of the timed key set.
pub struct ThumbChord {
    pub key: Key,
    pub plane: Layout<Cell>,
    pub tap: Cell,
    pub repeat: bool,
    pub continuous: bool,
}

impl Layout<Cell> {
    /// Dedicated thumb keys take precedence over their matrix positions.
    pub fn with_thumb_chords(&self, chords: &[ThumbChord]) -> Self {
        let reserved = |keys: &[Key]| chords.iter().any(|chord| keys.contains(&chord.key));
        let mut definitions: Vec<_> = self
            .legacy_definitions()
            .filter(|definition| !reserved(&definition.keys))
            .collect();
        for chord in chords {
            definitions.extend(
                chord
                    .plane
                    .legacy_definitions()
                    .filter(|definition| !reserved(&definition.keys))
                    .map(|mut definition| {
                        definition.keys.insert(0, chord.key);
                        if chord.continuous {
                            definition.continuous.push(chord.key);
                            definition.continuous_thumb = Some(chord.key);
                        }
                        definition.on_release = false;
                        definition.repeat_on_hold = false;
                        definition
                    }),
            );
            // An empty plane still allows the configured thumb tap.
            definitions.push(Definition {
                keys: vec![chord.key],
                continuous: Vec::new(),
                continuous_thumb: None,
                priority: 0,
                on_release: true,
                repeat_on_hold: chord.repeat,
                action: chord.tap.clone(),
            });
        }
        Layout::build(definitions, true).expect("validated thumb chord definitions")
    }

    fn legacy_definitions(&self) -> impl Iterator<Item = Definition<Cell>> + '_ {
        self.definitions
            .iter()
            .enumerate()
            .map(|(index, definition)| {
                let mut definition = definition.clone();
                if let Some(order) = self.legacy_order.get(index) {
                    definition.keys.clone_from(order);
                }
                definition
            })
    }
}

fn tags(mut line: &str) -> Option<Vec<String>> {
    let mut names = Vec::new();
    while !line.is_empty() {
        let (key, rest) = line.strip_prefix('<')?.split_once('>')?;
        if key.is_empty() || key.contains('<') {
            return None;
        }
        names.push(key.to_owned());
        line = rest.trim_start();
    }
    Some(names)
}

/// Delimit matrix fields outside quoted sequences. Quotes can follow bare keys.
fn fields(line: &str, at: Location) -> Result<Vec<(usize, &str)>, ReadError> {
    let mut fields = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    let mut start_byte = 0;
    let mut start_column = 0;
    for (column, (offset, c)) in line.char_indices().enumerate() {
        if let Some((delimiter, _)) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == delimiter {
                quote = None;
            }
        } else if c == '"' || c == '\'' {
            quote = Some((c, column));
        } else if c == ',' {
            fields.push((start_column, &line[start_byte..offset]));
            start_byte = offset + 1;
            start_column = column + 1;
        }
    }
    if let Some((_, column)) = quote {
        return Err(error(at.line, at.column + column, "unclosed quote"));
    }
    fields.push((start_column, &line[start_byte..]));
    Ok(fields)
}
