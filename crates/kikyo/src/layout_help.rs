use std::collections::{BTreeMap, BTreeSet};
#[cfg(windows)]
use std::ptr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kikyo_core::legacy::{
    Cell, KeySpec, KeyboardMap, SequentialShifts, ThumbMode, kana_lookup_strokes, kana_to_romaji,
};
use kikyo_core::{Key, Layout};
#[cfg(windows)]
use windows_sys::Win32::Foundation::*;
#[cfg(windows)]
use windows_sys::Win32::Graphics::Gdi::*;
#[cfg(windows)]
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
#[cfg(windows)]
use windows_sys::Win32::UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*};

use crate::profile::Thumb;

type Entries = BTreeMap<String, BTreeSet<String>>;

#[derive(Clone, Default)]
pub(crate) struct Index(Option<Arc<Entries>>);

impl Index {
    pub fn new(
        map: &KeyboardMap,
        kana_mode: bool,
        base: &Layout<Cell>,
        sequential: &SequentialShifts,
        thumbs: &[Thumb],
        pinky: &[Thumb],
    ) -> Self {
        let strokes = kana_lookup_strokes(map, kana_mode);
        let label = |key: Key| {
            map.key_names()
                .filter(|name| map.key_named(name) == Some(key))
                .min_by_key(|name| (name.len(), *name))
                .map(|name| name.to_ascii_uppercase())
                .unwrap_or_else(|| format!("Scan {:02X}", key.0))
        };
        let mut entries = BTreeMap::<String, BTreeSet<String>>::new();
        let mut add = |cell: &Cell, keys: String| {
            let Cell::Sequence(strokes_in_cell) = cell else {
                return;
            };
            let mut kana = String::new();
            let mut rest = strokes_in_cell.as_slice();
            if let [stroke] = rest
                && stroke.mods == Default::default()
                && let KeySpec::DirectString(value) = &stroke.key
                && value.chars().all(|c| query_romaji(c).is_some())
            {
                kana.clone_from(value);
                rest = &[];
            }
            while !rest.is_empty() {
                let Some((c, sequence)) = strokes.iter().find(|(_, seq)| rest.starts_with(seq))
                else {
                    return;
                };
                kana.push(*c);
                rest = &rest[sequence.len()..];
            }
            if kana.is_empty() {
                return;
            }
            let row = format!("{kana} → {keys}");
            for query in spellings(&kana) {
                entries.entry(query).or_default().insert(row.clone());
            }
        };
        let chord = |keys: &[Key]| {
            keys.iter()
                .copied()
                .map(label)
                .collect::<Vec<_>>()
                .join(" + ")
        };
        for (definition, order) in base.definitions() {
            add(&definition.action, chord(order));
        }
        for thumb in thumbs.iter().chain(pinky) {
            let Some(plane) = &thumb.plane else { continue };
            let separator = if thumb.mode == ThumbMode::Prefix {
                " → "
            } else {
                " + "
            };
            for (definition, order) in plane.definitions() {
                add(
                    &definition.action,
                    format!("{}{separator}{}", label(thumb.key), chord(order)),
                );
            }
        }
        for plane in &sequential.prefixes {
            let prefix = plane
                .path
                .iter()
                .copied()
                .map(label)
                .collect::<Vec<_>>()
                .join(" → ");
            for (&key, cell) in &plane.cells {
                add(cell, format!("{prefix} → {}", label(key)));
            }
        }
        Self(Some(Arc::new(entries)))
    }

    fn lookup(&self, query: &str) -> (Option<&BTreeSet<String>>, bool) {
        let Some(entries) = &self.0 else {
            return (None, false);
        };
        let mut matches = entries.range(query.to_owned()..);
        let exact = entries.get(query);
        if exact.is_some() {
            matches.next();
        }
        let longer = matches
            .next()
            .is_some_and(|(key, _)| key.starts_with(query));
        (exact, longer)
    }
}

fn query_romaji(kana: char) -> Option<&'static str> {
    match kana {
        'ー' => Some("-"),
        '、' => Some(","),
        '。' => Some("."),
        _ => kana_to_romaji(kana),
    }
}

fn spellings(kana: &str) -> BTreeSet<String> {
    let literal: String = kana.chars().filter_map(query_romaji).collect();
    let mut common = String::new();
    let mut alternatives = String::new();
    let mut chars = kana.chars().peekable();
    while let Some(c) = chars.next() {
        let roman = query_romaji(c).unwrap_or("");
        let next = chars.peek().copied();
        let vowel = match next {
            Some('ゃ' | 'ぁ') => Some('a'),
            Some('ぃ') => Some('i'),
            Some('ゅ' | 'ぅ') => Some('u'),
            Some('ぇ') => Some('e'),
            Some('ょ' | 'ぉ') => Some('o'),
            _ => None,
        };
        let stem = match (c, next) {
            ('し', Some('ゃ' | 'ゅ' | 'ょ' | 'ぇ')) => Some(("sh", "sy")),
            ('ち', Some('ゃ' | 'ゅ' | 'ょ' | 'ぇ')) => Some(("ch", "ty")),
            ('じ', Some('ゃ' | 'ゅ' | 'ょ' | 'ぇ')) => Some(("j", "zy")),
            ('ふ', Some('ぁ' | 'ぃ' | 'ぇ' | 'ぉ')) => Some(("f", "f")),
            ('う', Some('ぃ' | 'ぇ' | 'ぉ')) => Some(("w", "w")),
            ('く', Some('ぁ' | 'ぃ' | 'ぇ' | 'ぉ')) => Some(("kw", "kw")),
            ('ぐ', Some('ぁ' | 'ぃ' | 'ぇ' | 'ぉ')) => Some(("gw", "gw")),
            ('つ', Some('ぁ' | 'ぃ' | 'ぇ' | 'ぉ')) => Some(("ts", "ts")),
            ('ゔ', Some('ぁ' | 'ぃ' | 'ぇ' | 'ぉ')) => Some(("v", "v")),
            ('て', Some('ぃ')) => Some(("th", "t")),
            ('で', Some('ぃ')) => Some(("dh", "d")),
            ('て', Some('ゅ')) => Some(("thy", "thy")),
            ('で', Some('ゅ')) => Some(("dhy", "dhy")),
            ('と', Some('ぅ')) => Some(("tw", "tw")),
            ('ど', Some('ぅ')) => Some(("dw", "dw")),
            _ => None,
        };
        if let (Some((preferred, alternate)), Some(vowel)) = (stem, vowel) {
            common.extend(preferred.chars().chain([vowel]));
            alternatives.extend(alternate.chars().chain([vowel]));
            chars.next();
        } else if let (Some('ゃ' | 'ゅ' | 'ょ'), Some(stem), Some(vowel)) =
            (next, roman.strip_suffix('i'), vowel)
            && !stem.is_empty()
        {
            common.extend(stem.chars().chain(['y', vowel]));
            alternatives.extend(stem.chars().chain(['y', vowel]));
            chars.next();
        } else {
            common.push_str(match c {
                'ふ' => "fu",
                'ん' => "n",
                _ => roman,
            });
            alternatives.push_str(match c {
                'し' => "si",
                'ち' => "ti",
                'つ' => "tu",
                'じ' => "zi",
                _ => roman,
            });
        }
    }
    [literal, common, alternatives]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect()
}

#[cfg(windows)]
pub(crate) const WINDOW_CLASS: windows_sys::core::PCWSTR = windows_sys::w!("Kikyo2LayoutHelp");

#[cfg(windows)]
unsafe extern "system" fn popup_proc(
    #[cfg(windows)] window: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    unsafe {
        if message == WM_NCHITTEST {
            return HTTRANSPARENT as LRESULT;
        }
        if message != WM_PAINT {
            return DefWindowProcW(window, message, wp, lp);
        }
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(window, &mut paint);
        let mut rect = RECT::default();
        GetClientRect(window, &mut rect);
        FillRect(dc, &rect, GetSysColorBrush(COLOR_INFOBK));
        SetTextColor(dc, GetSysColor(COLOR_INFOTEXT));
        SetBkMode(dc, TRANSPARENT as i32);
        let font = SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
        let mut text = vec![0u16; (GetWindowTextLengthW(window) as usize) + 1];
        let len = GetWindowTextW(window, text.as_mut_ptr(), text.len() as i32);
        rect.top += 4;
        DrawTextW(dc, text.as_ptr(), len, &mut rect, DT_CENTER | DT_NOPREFIX);
        SelectObject(dc, font);
        EndPaint(window, &paint);
        0
    }
}

pub(crate) const PROMPT: &str = "配列ヘルプ　ローマ字を入力";
const SEARCH_TIMEOUT: Duration = Duration::from_secs(8);
pub(crate) const DEFAULT_RESULT_MS: u32 = 2200;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Position {
    #[default]
    Above,
    Below,
    Right,
    Left,
}

impl Position {
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "above" => Self::Above,
            "below" => Self::Below,
            "right" => Self::Right,
            "left" => Self::Left,
            _ => return None,
        })
    }

    #[cfg(windows)]
    fn place(self, caret: RECT, area: RECT, width: i32, height: i32) -> POINT {
        const GAP: i32 = 8;
        let above = caret.top - GAP - height;
        let below = caret.bottom + GAP;
        let left = caret.left - GAP - width;
        let right = caret.right + GAP;
        let (x, y) = match self {
            Self::Above if above < area.top && below + height <= area.bottom => (caret.left, below),
            Self::Below if below + height > area.bottom && above >= area.top => (caret.left, above),
            Self::Left if left < area.left && right + width <= area.right => (right, caret.top),
            Self::Right if right + width > area.right && left >= area.left => (left, caret.top),
            Self::Above => (caret.left, above),
            Self::Below => (caret.left, below),
            Self::Right => (right, caret.top),
            Self::Left => (left, caret.top),
        };
        POINT {
            x: x.clamp(area.left, area.right - width),
            y: y.clamp(area.top, area.bottom - height),
        }
    }
}

#[derive(Default)]
pub(crate) struct Options {
    pub enabled: bool,
    pub position: Position,
    pub duration: Option<Duration>,
}

impl Options {
    pub fn read(fields: &[(&str, &str, kikyo_core::legacy::Location)]) -> Result<Self, String> {
        let field = |name| fields.iter().rev().find(|(key, _, _)| *key == name);
        let enabled = match field("layout-help-enabled") {
            Some((_, "true", _)) => true,
            Some((_, "false", _)) => false,
            Some((_, _, at)) => {
                return Err(format!(
                    "{}:{}: 配列ヘルプのオン・オフを選択してください",
                    at.line, at.column
                ));
            }
            None => field("shortcut-layout-help")
                .is_some_and(|(_, value, _)| !matches!(*value, "" | "false")),
        };
        let mut options = Self {
            enabled,
            ..Self::default()
        };
        if enabled {
            if let Some((_, value, at)) = field("layout-help-position") {
                options.position = Position::parse(value).ok_or_else(|| {
                    format!(
                        "{}:{}: 配列ヘルプの表示位置を選択してください",
                        at.line, at.column
                    )
                })?;
            }
            if let Some((_, value, at)) = field("layout-help-duration-ms") {
                let ms: std::num::NonZeroU32 = value.parse().map_err(|_| {
                    format!(
                        "{}:{}: 配列ヘルプの表示時間は正の整数（ミリ秒）で入力してください",
                        at.line, at.column
                    )
                })?;
                options.duration = Some(Duration::from_millis(ms.get().into()));
            }
        }
        Ok(options)
    }

    pub fn skip_field(&self, name: &str) -> bool {
        matches!(
            name,
            "layout-help-enabled" | "layout-help-position" | "layout-help-duration-ms"
        ) || (!self.enabled && name == "shortcut-layout-help")
    }
}

pub(crate) enum SearchKey {
    Ignore,
    Cancel,
    Backspace,
    Search,
    Character(char),
    Other,
}

#[derive(Default)]
pub(crate) struct Help {
    pub index: Index,
    pub position: Position,
    pub result_duration: Option<Duration>,
    target: usize,
    trigger: u16,
    query: String,
    result: Option<String>,
    deadline: Option<Instant>,
    swallowed: BTreeSet<Key>,
    dirty: bool,
    #[cfg(windows)]
    window: HWND,
}

impl Help {
    pub fn start(&mut self, target: usize, trigger: u16) {
        if self.searching() {
            self.cancel();
        } else if target != 0 {
            self.target = target;
            self.trigger = trigger;
            self.query.clear();
            self.result = None;
            self.deadline = Some(Instant::now() + SEARCH_TIMEOUT);
            self.dirty = true;
        }
    }

    pub fn captures_keys(&self) -> bool {
        self.searching() || !self.swallowed.is_empty()
    }

    fn searching(&self) -> bool {
        self.deadline.is_some() && self.result.is_none()
    }

    pub fn cancel(&mut self) -> bool {
        let was_open = self.deadline.take().is_some();
        self.dirty |= was_open;
        was_open
    }

    #[cfg(windows)]
    pub fn key(&mut self, key: Key, vk: u16, up: bool, held: bool, shortcut: bool) -> bool {
        let input = match vk {
            VK_SHIFT | VK_LSHIFT | VK_RSHIFT => SearchKey::Ignore,
            VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU | VK_LWIN
            | VK_RWIN => SearchKey::Other,
            VK_ESCAPE => SearchKey::Cancel,
            VK_BACK => SearchKey::Backspace,
            VK_RETURN => SearchKey::Search,
            VK_OEM_MINUS | VK_SUBTRACT => SearchKey::Character('-'),
            VK_OEM_COMMA => SearchKey::Character(','),
            VK_OEM_PERIOD | VK_DECIMAL => SearchKey::Character('.'),
            0x41..=0x5a => SearchKey::Character((vk as u8).to_ascii_lowercase() as char),
            _ => SearchKey::Other,
        };
        self.search_key(key, vk, input, up, held, shortcut)
    }

    /// Search owns every captured down/up pair, including releases after dismissal.
    pub fn search_key(
        &mut self,
        key: Key,
        code: u16,
        input: SearchKey,
        up: bool,
        held: bool,
        shortcut: bool,
    ) -> bool {
        if up {
            return self.swallowed.remove(&key);
        }
        if self.swallowed.contains(&key) {
            return true;
        }
        if !self.searching() || held || code == self.trigger && shortcut {
            return false;
        }
        if shortcut {
            self.cancel();
            return false;
        }
        match input {
            SearchKey::Ignore => return false,
            SearchKey::Cancel => {
                self.cancel();
            }
            SearchKey::Backspace => {
                self.query.pop();
                self.dirty = true;
                self.deadline = Some(Instant::now() + SEARCH_TIMEOUT);
            }
            SearchKey::Search => self.finish(),
            SearchKey::Character(letter) => {
                if self.query.len() < 32 {
                    self.query.push(letter);
                }
                let (exact, longer) = self.index.lookup(&self.query);
                if exact.is_some() && !longer && self.query != "n" {
                    self.finish();
                } else {
                    self.dirty = true;
                    self.deadline = Some(Instant::now() + SEARCH_TIMEOUT);
                }
            }
            SearchKey::Other => {
                self.cancel();
                return false;
            }
        }
        self.swallowed.insert(key);
        true
    }

    fn finish(&mut self) {
        if self.query.is_empty() {
            self.cancel();
            return;
        }
        let (exact, _) = self.index.lookup(&self.query);
        self.result = Some(exact.map_or_else(
            || format!("{} に該当する打鍵がありません", self.query),
            |rows| {
                let mut text = rows.iter().take(4).cloned().collect::<Vec<_>>().join("\n");
                if rows.len() > 4 {
                    text.push_str(&format!("\nほか {} 件", rows.len() - 4));
                }
                text
            },
        ));
        self.deadline = Some(
            Instant::now()
                + self
                    .result_duration
                    .unwrap_or(Duration::from_millis(DEFAULT_RESULT_MS.into())),
        );
        self.dirty = true;
    }

    pub fn content(&mut self, target: usize) -> Option<Option<String>> {
        if self.target != target || self.deadline.is_some_and(|due| due <= Instant::now()) {
            self.cancel();
        }
        std::mem::take(&mut self.dirty).then(|| {
            self.deadline.map(|_| {
                self.result.clone().unwrap_or_else(|| {
                    if self.query.is_empty() {
                        PROMPT.into()
                    } else {
                        format!("{}　　Enter で検索", self.query)
                    }
                })
            })
        })
    }

    #[cfg(target_os = "macos")]
    pub fn reset_keys(&mut self) {
        self.cancel();
        self.swallowed.clear();
    }

    #[cfg(windows)]
    pub fn update(&mut self, foreground: HWND) -> u32 {
        match self.content(foreground as usize) {
            Some(Some(text)) => {
                self.show(foreground, &text);
                if self.window.is_null() {
                    self.cancel();
                }
            }
            Some(None) if !self.window.is_null() => unsafe {
                ShowWindow(self.window, SW_HIDE);
            },
            _ => {}
        }
        self.deadline.map_or(u32::MAX, |due| {
            due.saturating_duration_since(Instant::now())
                .as_millis()
                .max(1) as u32
        })
    }

    #[cfg(windows)]
    fn show(&mut self, foreground: HWND, text: &str) {
        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        unsafe {
            if self.window.is_null() {
                let instance = GetModuleHandleW(ptr::null());
                let class = WNDCLASSW {
                    lpfnWndProc: Some(popup_proc),
                    hInstance: instance,
                    lpszClassName: WINDOW_CLASS,
                    ..Default::default()
                };
                if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                    return;
                }
                self.window = CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                    WINDOW_CLASS,
                    ptr::null(),
                    WS_POPUP | WS_BORDER,
                    0,
                    0,
                    0,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    instance,
                    ptr::null(),
                );
                if self.window.is_null() {
                    return;
                }
            }
            SetWindowTextW(self.window, text.as_ptr());
            let anchor = anchor(foreground);
            let monitor = MonitorFromRect(&anchor, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return;
            }
            let dc = GetDC(self.window);
            let old = SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT));
            let mut bounds = RECT::default();
            DrawTextW(
                dc,
                text.as_ptr() as *mut u16,
                -1,
                &mut bounds,
                DT_CALCRECT | DT_NOPREFIX,
            );
            SelectObject(dc, old);
            ReleaseDC(self.window, dc);
            let area = info.rcWork;
            let width = (bounds.right + 24).clamp(1, (area.right - area.left).max(1));
            let height = (bounds.bottom + 8).clamp(1, (area.bottom - area.top).max(1));
            let position = self.position.place(anchor, area, width, height);
            ShowWindow(self.window, SW_SHOWNOACTIVATE);
            SetWindowPos(
                self.window,
                HWND_TOPMOST,
                position.x,
                position.y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            RedrawWindow(
                self.window,
                ptr::null(),
                ptr::null_mut(),
                RDW_INVALIDATE | RDW_UPDATENOW,
            );
        }
    }
}

#[cfg(windows)]
impl Drop for Help {
    fn drop(&mut self) {
        if !self.window.is_null() {
            unsafe { DestroyWindow(self.window) };
        }
    }
}

#[cfg(windows)]
fn anchor(foreground: HWND) -> RECT {
    let point_rect = |point: POINT| RECT {
        left: point.x,
        top: point.y,
        right: point.x + 1,
        bottom: point.y + 1,
    };
    unsafe {
        let thread = GetWindowThreadProcessId(foreground, ptr::null_mut());
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(thread, &mut gui) != 0 && !gui.hwndCaret.is_null() {
            let caret = gui.rcCaret;
            let mut top_left = POINT {
                x: caret.left,
                y: caret.top,
            };
            let mut bottom_right = POINT {
                x: caret.right,
                y: caret.bottom,
            };
            if ClientToScreen(gui.hwndCaret, &mut top_left) != 0
                && ClientToScreen(gui.hwndCaret, &mut bottom_right) != 0
            {
                return RECT {
                    left: top_left.x,
                    top: top_left.y,
                    right: bottom_right.x.max(top_left.x + 1),
                    bottom: bottom_right.y.max(top_left.y + 1),
                };
            }
        }
        let mut rect = RECT::default();
        GetWindowRect(foreground, &mut rect);
        let mut pointer = POINT::default();
        if GetCursorPos(&mut pointer) != 0 && PtInRect(&rect, pointer) != 0 {
            return point_rect(pointer);
        }
        point_rect(POINT {
            x: rect.left + 12,
            y: rect.top + 40,
        })
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::profile::Snapshot;
    use kikyo_core::legacy::physical_key;

    #[test]
    fn popup_positions_follow_the_caret_and_stay_on_screen() {
        let area = RECT {
            left: -500,
            top: 0,
            right: 0,
            bottom: 400,
        };
        let caret = RECT {
            left: -300,
            top: 100,
            right: -298,
            bottom: 120,
        };
        for (side, expected) in [
            (Position::Above, (-300, 72)),
            (Position::Below, (-300, 128)),
            (Position::Right, (-290, 100)),
            (Position::Left, (-388, 100)),
        ] {
            let point = side.place(caret, area, 80, 20);
            assert_eq!((point.x, point.y), expected);
        }
        let edge = RECT {
            left: -3,
            right: -1,
            ..caret
        };
        assert_eq!(Position::Right.place(edge, area, 80, 20).x, -91);
    }

    #[test]
    fn bundled_shingeta_looks_up_kana_in_both_output_modes() {
        for (path, bytes) in [
            (
                "新下駄配列.kky",
                include_bytes!("../../../layout/新下駄配列.kky").as_slice(),
            ),
            (
                "新下駄配列かな.kky",
                include_bytes!("../../../layout/新下駄配列かな.kky").as_slice(),
            ),
        ] {
            let snapshot = Snapshot::File {
                path: path.into(),
                bytes: bytes.to_vec(),
            };
            assert!(snapshot.compile().unwrap().help.0.is_none());
            let planes = snapshot.compile_for_runtime(true).unwrap();
            let (long_vowel, _) = planes.help.lookup("-");
            assert!(
                long_vowel.unwrap().contains("ー → Q"),
                "{path}: {long_vowel:?}"
            );
            let mut help = Help::default();
            help.index = planes.help.clone();
            help.deadline = Some(Instant::now() + SEARCH_TIMEOUT);
            let hyphen = physical_key(0x0c, false);
            assert!(help.key(hyphen, VK_OEM_MINUS, false, false, false));
            assert!(help.key(hyphen, VK_OEM_MINUS, true, false, false));
            assert!(help.result.as_deref().unwrap().contains("ー → Q"));
            for (query, kana, vk, scan) in [
                (",", "、", VK_OEM_COMMA, 0x33),
                (".", "。", VK_OEM_PERIOD, 0x34),
            ] {
                let prefix = format!("{kana} → ");
                assert!(
                    planes
                        .help
                        .lookup(query)
                        .0
                        .unwrap()
                        .iter()
                        .any(|row| row.starts_with(&prefix)),
                    "{path}: {query}"
                );
                help.deadline = Some(Instant::now() + SEARCH_TIMEOUT);
                help.result = None;
                help.query.clear();
                let key = physical_key(scan, false);
                assert!(help.key(key, vk, false, false, false));
                assert!(help.key(key, vk, true, false, false));
                assert!(help.result.as_deref().unwrap().contains(&prefix));
            }
            let (result, _) = planes.help.lookup("do");
            assert!(result.unwrap().contains("ど → S + I"), "{path}: {result:?}");
            assert!(
                planes
                    .help
                    .lookup("kya")
                    .0
                    .unwrap()
                    .iter()
                    .any(|row| row.starts_with("きゃ → "))
            );
        }
    }

    #[test]
    fn completing_search_only_keeps_ownership_of_search_key_releases() {
        let mut help = Help::default();
        help.index = Index(Some(Arc::new(BTreeMap::from([(
            "do".into(),
            BTreeSet::from(["ど → S + I".into()]),
        )]))));
        help.deadline = Some(Instant::now() + SEARCH_TIMEOUT);
        help.result_duration = Some(Duration::from_millis(4100));
        let before = Instant::now();
        let d = physical_key(0x20, false);
        let o = physical_key(0x18, false);
        let s = physical_key(0x1f, false);
        assert!(help.key(d, b'D'.into(), false, false, false));
        assert!(help.key(o, b'O'.into(), false, false, false));
        assert_eq!(help.result.as_deref(), Some("ど → S + I"));
        let deadline = help.deadline.unwrap();
        assert!(deadline >= before + Duration::from_millis(4100));
        assert!(deadline <= Instant::now() + Duration::from_millis(4100));
        assert!(help.key(o, b'O'.into(), false, false, false));
        assert!(!help.key(s, b'S'.into(), false, false, false));
        assert!(help.key(o, b'O'.into(), true, false, false));
        assert!(help.key(d, b'D'.into(), true, false, false));
        assert!(!help.key(o, b'O'.into(), false, false, false));
    }
}
#[cfg(all(test, windows))]
#[test]
fn layout_help_creates_a_visible_popup() {
    let mut help = Help::default();
    help.show(unsafe { GetDesktopWindow() }, "ど → S + I");
    assert!(
        !help.window.is_null(),
        "{}",
        std::io::Error::last_os_error()
    );
    assert_ne!(
        unsafe { IsWindowVisible(help.window) },
        0,
        "{}",
        std::io::Error::last_os_error()
    );
}
