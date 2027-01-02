use std::ffi::c_void;
use std::ptr;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    HWND, RPC_E_CHANGED_MODE, S_FALSE, S_OK, SysFreeString, SysStringLen,
};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::UI::Accessibility::{CUIAutomation, TreeScope, TreeScope_Descendants};
use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowExW, FindWindowW};
use windows_sys::core::{BSTR, GUID, HRESULT};
use windows_sys::w;

/// IID_IUIAutomation: {30cbe57d-d9d0-452a-ab13-7ac5ac4825ee}
const IID_IUI_AUTOMATION: GUID = GUID::from_u128(0x30cbe57d_d9d0_452a_ab13_7ac5ac4825ee);

// Segoe Fluent Icons / Segoe MDL2 Assets PUA glyphs used by Windows taskbar IME mode indicator.
const GLYPH_HALF_ALPHA: char = '\u{E97E}';
const GLYPH_FULL_ALPHA: char = '\u{E97F}';
const GLYPH_FULL_HIRAGANA: char = '\u{E986}';
const GLYPH_FULL_KATAKANA: char = '\u{E987}';
const GLYPH_HALF_KATAKANA: char = '\u{E988}';
const GLYPH_LANGUAGE_SWITCHER: char = '\u{E614}';

const REDISCOVERY_COOLDOWN: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum IndicatorImeState {
    Japanese,
    Off,
}

/// Pure classifier for text exposed by Windows taskbar IME mode UIA elements
/// (Windows 11 XAML SystemTrayIcon glyphs and Windows 10 IMEModeButton names).
pub(crate) fn classify_indicator_text(text: &str) -> Option<IndicatorImeState> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Segoe Fluent Icons / Segoe MDL2 Assets glyphs (language-independent).
    for ch in trimmed.chars() {
        match ch {
            GLYPH_FULL_HIRAGANA | GLYPH_FULL_KATAKANA | GLYPH_HALF_KATAKANA => {
                return Some(IndicatorImeState::Japanese);
            }
            GLYPH_HALF_ALPHA | GLYPH_FULL_ALPHA => {
                return Some(IndicatorImeState::Off);
            }
            _ => {}
        }
    }

    // 2. Exact short labels used by Windows 10 IMEModeButton or desktop language bar.
    match trimmed {
        "あ" | "ア" | "ｱ" | "ひらがな" | "全角カタカナ" | "半角カタカナ" | "カタカナ" =>
        {
            return Some(IndicatorImeState::Japanese);
        }
        "A" | "Ａ" | "半角英数" | "全角英数" | "直接入力" | "×" | "✕" | "✖" => {
            return Some(IndicatorImeState::Off);
        }
        _ => {}
    }

    // 3. Descriptive labels (e.g. Windows 10 localized UIA names). Check Off first so
    // "IME is disabled" or "Alphanumeric" never falls into Japanese.
    let lower = trimmed.to_lowercase();
    for off_marker in [
        "ime が無効",
        "imeは無効",
        "ime is disabled",
        "ime disabled",
        "半角英数",
        "全角英数",
        "直接入力",
        "alphanumeric",
        "direct input",
    ] {
        if lower.contains(off_marker) {
            return Some(IndicatorImeState::Off);
        }
    }
    for jp_marker in [
        "ひらがな",
        "全角カタカナ",
        "半角カタカナ",
        "hiragana",
        "katakana",
    ] {
        if lower.contains(jp_marker) {
            return Some(IndicatorImeState::Japanese);
        }
    }
    None
}

fn is_ime_options_button_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("ime オプション")
        || lower.contains("ime options")
        || lower.contains("ime モード")
        || lower.contains("ime mode")
}

struct ComPtr(std::ptr::NonNull<c_void>);

impl ComPtr {
    unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
        std::ptr::NonNull::new(ptr).map(Self)
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    unsafe fn vtable(&self) -> *const *const c_void {
        unsafe { *(self.0.as_ptr() as *const *const *const c_void) }
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        unsafe {
            // IUnknown::Release is slot 2.
            let release: extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(*self.vtable().add(2));
            release(self.0.as_ptr());
        }
    }
}

fn bstr_to_string_and_free(bstr: BSTR) -> String {
    if bstr.is_null() {
        return String::new();
    }
    let text = unsafe {
        let len = SysStringLen(bstr) as usize;
        let slice = std::slice::from_raw_parts(bstr, len);
        String::from_utf16_lossy(slice)
    };
    unsafe { SysFreeString(bstr) };
    text
}

// IUIAutomation methods (verified against Windows SDK 10.0.26100.0 UIAutomationClient.h):
//   [6]  ElementFromHandle(hwnd, *mut *mut IUIAutomationElement)
//   [16] get_RawViewWalker(*mut *mut IUIAutomationTreeWalker)
//   [21] CreateTrueCondition(*mut *mut IUIAutomationCondition)
fn uia_element_from_handle(uia: &ComPtr, hwnd: HWND) -> Option<ComPtr> {
    let mut elem: *mut c_void = ptr::null_mut();
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, HWND, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*uia.vtable().add(6));
        f(uia.as_ptr(), hwnd, &mut elem)
    };
    if hr < 0 {
        return None;
    }
    unsafe { ComPtr::from_raw(elem) }
}

fn uia_raw_view_walker(uia: &ComPtr) -> Option<ComPtr> {
    let mut walker: *mut c_void = ptr::null_mut();
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*uia.vtable().add(16));
        f(uia.as_ptr(), &mut walker)
    };
    if hr < 0 {
        return None;
    }
    unsafe { ComPtr::from_raw(walker) }
}

fn uia_create_true_condition(uia: &ComPtr) -> Option<ComPtr> {
    let mut cond: *mut c_void = ptr::null_mut();
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*uia.vtable().add(21));
        f(uia.as_ptr(), &mut cond)
    };
    if hr < 0 {
        return None;
    }
    unsafe { ComPtr::from_raw(cond) }
}

// IUIAutomationElement methods:
//   [6]  FindAll(scope, condition, *mut *mut IUIAutomationElementArray)
//   [23] get_CurrentName(*mut BSTR)
//   [29] get_CurrentAutomationId(*mut BSTR)
//   [30] get_CurrentClassName(*mut BSTR)
fn elem_find_all(elem: &ComPtr, scope: TreeScope, cond: &ComPtr) -> Option<ComPtr> {
    let mut array: *mut c_void = ptr::null_mut();
    let hr = unsafe {
        let f: extern "system" fn(
            *mut c_void,
            TreeScope,
            *mut c_void,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(*elem.vtable().add(6));
        f(elem.as_ptr(), scope, cond.as_ptr(), &mut array)
    };
    if hr < 0 {
        return None;
    }
    unsafe { ComPtr::from_raw(array) }
}

fn elem_bstr_prop(elem: &ComPtr, slot: usize) -> Option<String> {
    let mut bstr: BSTR = ptr::null_mut();
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *mut BSTR) -> HRESULT =
            std::mem::transmute(*elem.vtable().add(slot));
        f(elem.as_ptr(), &mut bstr)
    };
    if hr < 0 {
        if !bstr.is_null() {
            unsafe { SysFreeString(bstr) };
        }
        return None;
    }
    Some(bstr_to_string_and_free(bstr))
}

fn elem_current_name(elem: &ComPtr) -> Option<String> {
    elem_bstr_prop(elem, 23)
}

fn elem_current_automation_id(elem: &ComPtr) -> Option<String> {
    elem_bstr_prop(elem, 29)
}

fn elem_current_class_name(elem: &ComPtr) -> Option<String> {
    elem_bstr_prop(elem, 30)
}

// IUIAutomationElementArray methods:
//   [3] get_Length(*mut i32)
//   [4] GetElement(index, *mut *mut IUIAutomationElement)
fn array_len(array: &ComPtr) -> i32 {
    let mut len = 0i32;
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *mut i32) -> HRESULT =
            std::mem::transmute(*array.vtable().add(3));
        f(array.as_ptr(), &mut len)
    };
    if hr < 0 { 0 } else { len.max(0) }
}

fn array_get(array: &ComPtr, index: i32) -> Option<ComPtr> {
    let mut elem: *mut c_void = ptr::null_mut();
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*array.vtable().add(4));
        f(array.as_ptr(), index, &mut elem)
    };
    if hr < 0 {
        return None;
    }
    unsafe { ComPtr::from_raw(elem) }
}

// IUIAutomationTreeWalker methods:
//   [4] GetFirstChildElement(elem, *mut *mut IUIAutomationElement)
//   [6] GetNextSiblingElement(elem, *mut *mut IUIAutomationElement)
fn walker_first_child(walker: &ComPtr, elem: &ComPtr) -> Option<ComPtr> {
    let mut child: *mut c_void = ptr::null_mut();
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*walker.vtable().add(4));
        f(walker.as_ptr(), elem.as_ptr(), &mut child)
    };
    if hr < 0 {
        return None;
    }
    unsafe { ComPtr::from_raw(child) }
}

fn walker_next_sibling(walker: &ComPtr, elem: &ComPtr) -> Option<ComPtr> {
    let mut next: *mut c_void = ptr::null_mut();
    let hr = unsafe {
        let f: extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*walker.vtable().add(6));
        f(walker.as_ptr(), elem.as_ptr(), &mut next)
    };
    if hr < 0 {
        return None;
    }
    unsafe { ComPtr::from_raw(next) }
}

enum CachedTarget {
    /// Direct text element (e.g. Win11 InnerTextBlock or Win10 IMEModeButton).
    Element(ComPtr),
    /// Parent SystemTrayIcon button whose immediate children hold the mode glyph.
    Button(ComPtr),
}

/// Reads the Windows taskbar IME mode indicator on the background monitor thread
/// as a fallback when IMM32 reports open=0 and conversion=0 (e.g. pure-TSF controls
/// such as MS-Office NetUIHWND comment editors).
pub(crate) struct TrayImeIndicator {
    com_initialized: bool,
    uia: Option<ComPtr>,
    walker: Option<ComPtr>,
    true_cond: Option<ComPtr>,
    tray_hwnd: usize,
    cached: Option<CachedTarget>,
    last_discovery: Option<Instant>,
}

impl TrayImeIndicator {
    pub(crate) fn new() -> Self {
        let hr = unsafe { CoInitializeEx(ptr::null(), COINIT_MULTITHREADED as u32) };
        let com_initialized = hr == S_OK || hr == S_FALSE;
        let com_usable = com_initialized || hr == RPC_E_CHANGED_MODE;
        let uia = if com_usable {
            let mut raw: *mut c_void = ptr::null_mut();
            let created = unsafe {
                CoCreateInstance(
                    &CUIAutomation,
                    ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_IUI_AUTOMATION,
                    &mut raw,
                )
            };
            if created >= 0 {
                unsafe { ComPtr::from_raw(raw) }
            } else {
                None
            }
        } else {
            None
        };
        let walker = uia.as_ref().and_then(uia_raw_view_walker);
        let true_cond = uia.as_ref().and_then(uia_create_true_condition);
        Self {
            com_initialized,
            uia,
            walker,
            true_cond,
            tray_hwnd: 0,
            cached: None,
            last_discovery: None,
        }
    }

    pub(crate) fn probe(&mut self) -> Option<IndicatorImeState> {
        if self.uia.is_none() || self.true_cond.is_none() {
            return None;
        }
        let tray_hwnd = unsafe { FindWindowW(w!("Shell_TrayWnd"), ptr::null()) };
        if tray_hwnd.is_null() {
            self.cached = None;
            self.tray_hwnd = 0;
            return None;
        }
        let tray_key = tray_hwnd as usize;
        if self.tray_hwnd != tray_key {
            self.tray_hwnd = tray_key;
            self.cached = None;
            self.last_discovery = None;
        }

        if let Some(state) = self.read_cached() {
            return Some(state);
        }

        // Cache missed or became stale (e.g. Explorer restart or XAML re-render).
        if let Some(last) = self.last_discovery
            && last.elapsed() < REDISCOVERY_COOLDOWN
        {
            return None;
        }
        self.last_discovery = Some(Instant::now());
        self.cached = self.discover(tray_hwnd);
        self.read_cached()
    }

    fn read_cached(&mut self) -> Option<IndicatorImeState> {
        let target = self.cached.as_ref()?;
        match target {
            CachedTarget::Element(elem) => match elem_current_name(elem) {
                Some(name) => {
                    if let Some(state) = classify_indicator_text(&name) {
                        return Some(state);
                    }
                    // Empty text or unrecognized glyph (e.g. IME disabled cross) does not
                    // necessarily mean the element is stale; keep it unless COM fails.
                    if name.trim().is_empty() {
                        self.cached = None;
                    }
                    None
                }
                None => {
                    self.cached = None;
                    None
                }
            },
            CachedTarget::Button(button) => {
                let walker = self.walker.as_ref()?;
                let mut child = walker_first_child(walker, button);
                let mut saw_any_child = false;
                while let Some(node) = child {
                    saw_any_child = true;
                    if let Some(name) = elem_current_name(&node)
                        && let Some(state) = classify_indicator_text(&name)
                    {
                        return Some(state);
                    }
                    child = walker_next_sibling(walker, &node);
                }
                if !saw_any_child && elem_current_name(button).is_none() {
                    self.cached = None;
                }
                None
            }
        }
    }

    fn discover(&self, tray_hwnd: HWND) -> Option<CachedTarget> {
        let uia = self.uia.as_ref()?;
        let true_cond = self.true_cond.as_ref()?;

        // Prefer classic Windows 10 TrayInputIndicatorWClass subtree when present (very small).
        let notify =
            unsafe { FindWindowExW(tray_hwnd, ptr::null_mut(), w!("TrayNotifyWnd"), ptr::null()) };
        if !notify.is_null() {
            let indicator_hwnd = unsafe {
                FindWindowExW(
                    notify,
                    ptr::null_mut(),
                    w!("TrayInputIndicatorWClass"),
                    ptr::null(),
                )
            };
            if !indicator_hwnd.is_null()
                && let Some(root) = uia_element_from_handle(uia, indicator_hwnd)
                && let Some(found) = self.discover_in_classic_indicator(&root, true_cond)
            {
                return Some(found);
            }
        }

        // Windows 11 XAML taskbar: scan Shell_TrayWnd descendants (typically ~40 elements).
        let root = uia_element_from_handle(uia, tray_hwnd)?;
        self.discover_in_win11_tray(&root, true_cond)
    }

    fn discover_in_classic_indicator(
        &self,
        root: &ComPtr,
        true_cond: &ComPtr,
    ) -> Option<CachedTarget> {
        let array = elem_find_all(root, TreeScope_Descendants, true_cond)?;
        let count = array_len(&array);
        let mut fallback_button = None;
        for i in 0..count {
            let Some(elem) = array_get(&array, i) else {
                continue;
            };
            let auto_id = elem_current_automation_id(&elem).unwrap_or_default();
            let class_name = elem_current_class_name(&elem).unwrap_or_default();
            if auto_id == "IMEModeButton" || class_name == "IMEModeButton" {
                return Some(CachedTarget::Element(elem));
            }
            if fallback_button.is_none()
                && let Some(name) = elem_current_name(&elem)
                && classify_indicator_text(&name).is_some()
            {
                fallback_button = Some(CachedTarget::Element(elem));
            }
        }
        fallback_button
    }

    fn discover_in_win11_tray(&self, root: &ComPtr, true_cond: &ComPtr) -> Option<CachedTarget> {
        let walker = self.walker.as_ref()?;
        let array = elem_find_all(root, TreeScope_Descendants, true_cond)?;
        let count = array_len(&array);
        let mut fallback_button = None;
        for i in 0..count {
            let Some(elem) = array_get(&array, i) else {
                continue;
            };
            let auto_id = elem_current_automation_id(&elem).unwrap_or_default();
            if auto_id == "IMEModeButton" {
                return Some(CachedTarget::Element(elem));
            }
            if auto_id != "SystemTrayIcon" {
                continue;
            }
            let btn_name = elem_current_name(&elem).unwrap_or_default();
            let mut child = walker_first_child(walker, &elem);
            let mut is_language_switcher = false;
            while let Some(node) = child {
                if let Some(name) = elem_current_name(&node) {
                    if name.contains(GLYPH_LANGUAGE_SWITCHER) {
                        is_language_switcher = true;
                    } else if classify_indicator_text(&name).is_some() {
                        // Cache the TextBlock directly for single-call reads.
                        return Some(CachedTarget::Element(node));
                    }
                }
                child = walker_next_sibling(walker, &node);
            }
            if !is_language_switcher
                && fallback_button.is_none()
                && is_ime_options_button_name(&btn_name)
            {
                fallback_button = Some(CachedTarget::Button(elem));
            }
        }
        fallback_button
    }
}

impl Drop for TrayImeIndicator {
    fn drop(&mut self) {
        // Release all COM pointers before calling CoUninitialize.
        self.cached = None;
        self.true_cond = None;
        self.walker = None;
        self.uia = None;
        if self.com_initialized {
            unsafe { CoUninitialize() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_win11_ime_glyphs_and_win10_labels() {
        for japanese in [
            "\u{E986}",
            "\u{E987}",
            "\u{E988}",
            "あ",
            "ア",
            "ｱ",
            "ひらがな",
            "全角カタカナ",
            "半角カタカナ",
            "IME モード - ひらがな",
            "Japanese - Hiragana",
            "Full-width Katakana",
        ] {
            assert_eq!(
                classify_indicator_text(japanese),
                Some(IndicatorImeState::Japanese),
                "input={japanese:?}"
            );
        }

        for off in [
            "\u{E97E}",
            "\u{E97F}",
            "A",
            "Ａ",
            "半角英数",
            "全角英数",
            "直接入力",
            "×",
            "IME が無効です",
            "IME is disabled",
            "Half-width Alphanumeric",
            "Direct Input",
        ] {
            assert_eq!(
                classify_indicator_text(off),
                Some(IndicatorImeState::Off),
                "input={off:?}"
            );
        }

        for unknown in [
            "",
            "   ",
            "\u{E971}",
            "\u{E614}",
            "トレイ入力インジケーター 右クリックして IME オプションを開きます",
            "Microsoft IME",
        ] {
            assert_eq!(classify_indicator_text(unknown), None, "input={unknown:?}");
        }
    }

    #[test]
    fn recognizes_ime_options_button_names() {
        assert!(is_ime_options_button_name(
            "トレイ入力インジケーター 右クリックして IME オプションを開きます"
        ));
        assert!(is_ime_options_button_name(
            "Tray Input Indicator Right-click to open IME options"
        ));
        assert!(!is_ime_options_button_name(
            "非表示のアイコンを表示する 隠れているインジケーターを表示します"
        ));
    }

    #[test]
    #[ignore = "requires an interactive Windows taskbar with an IME indicator"]
    fn live_tray_indicator_reads_taskbar_ime_state() {
        let mut indicator = TrayImeIndicator::new();
        let first = indicator.probe();
        let second = indicator.probe();
        assert!(first.is_some(), "expected taskbar IME indicator state");
        assert_eq!(first, second);
    }
}
