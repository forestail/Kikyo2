use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use std::{mem, ptr, thread};

use crate::profile::{LiveIme, LiveOptions, Planes, Selection, Updates};
use crate::shortcuts::{Action, Shortcut, Shortcuts};
use crate::typing::Typing;
use crate::windows_exclusions::{Exclusions, Rule};
use crate::windows_ime_indicator::{IndicatorImeState, TrayImeIndicator};
use crate::windows_tray::Tray;
use kikyo_core::legacy::{KeySpec, KeyStroke, Modifiers, physical_key};
use kikyo_core::{Context, Input, Key};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::{Console::*, LibraryLoader::*, Threading::*};
use windows_sys::Win32::UI::{Input::Ime::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*};

const INJECTED_BY_KIKYO: usize = 0x4B49_4B32;
const INJECTED_BATCH_END: usize = 0x4B49_3245;
const WM_STOP: u32 = WM_APP + 1;
const WM_INPUT_READY: u32 = WM_APP + 2;
const WM_SET_ENABLED: u32 = WM_APP + 3;
const HOTKEY_BASE: i32 = 1;
const IMC_GETOPENSTATUS: usize = 5;
const IMC_SETOPENSTATUS: usize = 6;
const IMC_GETCONVERSIONMODE: usize = 1;
const IME_MESSAGE_TIMEOUT_MS: u32 = 25;
const MAX_IME_PROBE_RETRIES: u8 = 3;
const JAPANESE: u16 = 0x0411;
// Allow the IME to establish the first composition before modifying it.
const INITIAL_KANA_MARK_DELAY: Duration = Duration::from_millis(100);
const PHYSICAL_SHIFTS: [Key; 2] = [physical_key(0x2a, false), physical_key(0x36, false)];

fn physical_extended(scan: u16, extended: bool) -> bool {
    // Windows WH_KEYBOARD_LL sets LLKHF_EXTENDED on Right Shift (0x36), while Set 1
    // and Kikyo2's normalized key definitions treat both Shift keys as non-extended.
    extended && !matches!(scan, 0x2a | 0x36)
}

fn resolve_hook_key(
    vk: u32,
    scan: u32,
    flags: u32,
    hkl: impl FnOnce() -> usize,
) -> Option<(u16, bool, Key)> {
    let mut scan = scan as u16;
    let mut extended = flags & LLKHF_EXTENDED != 0;
    if scan == 0 {
        let mapped = unsafe { MapVirtualKeyExW(vk, MAPVK_VK_TO_VSC_EX, hkl() as HKL) };
        scan = mapped as u16 & 0xff;
        extended |= mapped & 0xff00 == 0xe000;
        if scan == 0 {
            return None;
        }
    }
    extended = physical_extended(scan, extended);
    Some((scan, extended, physical_key(scan, extended)))
}
const MODIFIERS: [(u16, Key); 6] = [
    (VK_LCONTROL, physical_key(0x1d, false)),
    (VK_RCONTROL, physical_key(0x1d, true)),
    (VK_LMENU, physical_key(0x38, false)),
    (VK_RMENU, physical_key(0x38, true)),
    (VK_LWIN, physical_key(0x5b, true)),
    (VK_RWIN, physical_key(0x5c, true)),
];

static MAIN_THREAD: AtomicU32 = AtomicU32::new(0);
#[cfg(test)]
static TEST_WINDOW: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
const TEST_INPUT: usize = 0x4B49_5445;
thread_local! {
    static STATE: RefCell<Option<Runtime>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Focus {
    foreground: usize,
    control: usize,
    hkl: usize,
}

impl Focus {
    fn current() -> Self {
        unsafe {
            let window = GetForegroundWindow();
            if window.is_null() {
                return Self::default();
            }
            let id = GetWindowThreadProcessId(window, ptr::null_mut());
            let mut gui = GUITHREADINFO {
                cbSize: mem::size_of::<GUITHREADINFO>() as u32,
                ..mem::zeroed()
            };
            let focus = if GetGUIThreadInfo(id, &mut gui) != 0 && !gui.hwndFocus.is_null() {
                gui.hwndFocus
            } else {
                window
            };
            Self {
                foreground: window as usize,
                control: focus as usize,
                hkl: GetKeyboardLayout(id) as usize,
            }
        }
    }

    fn ime_window(self) -> HWND {
        unsafe { ImmGetDefaultIMEWnd(self.control as HWND) }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Mode {
    #[default]
    Off,
    Japanese {
        roman_flag: Option<bool>,
    },
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct ForegroundSample {
    focus: Focus,
    mode: Mode,
    allowed: bool,
    method: LiveIme,
}

type ForegroundState = Arc<RwLock<ForegroundSample>>;

struct MonitorWake(HANDLE);

// SAFETY: A Win32 event handle can be signaled and waited on across threads.
unsafe impl Send for MonitorWake {}
unsafe impl Sync for MonitorWake {}

impl MonitorWake {
    fn new() -> Option<Self> {
        let handle = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
        (!handle.is_null()).then_some(Self(handle))
    }

    fn wake(&self) {
        unsafe {
            SetEvent(self.0);
        }
    }

    fn wait(&self, timeout_ms: u32) -> bool {
        unsafe { WaitForSingleObject(self.0, timeout_ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for MonitorWake {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

fn ime_message(window: HWND, command: usize, argument: isize) -> Option<usize> {
    if window.is_null() {
        return None;
    }
    let mut result = 0;
    let sent = unsafe {
        SendMessageTimeoutW(
            window,
            WM_IME_CONTROL,
            command,
            argument,
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            IME_MESSAGE_TIMEOUT_MS,
            &mut result,
        )
    };
    (sent != 0).then_some(result)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ImmProbe {
    Japanese { roman_flag: Option<bool> },
    ExplicitOff,
    IndeterminateOff,
    Unanswered,
}

fn finalize_imm_probe(
    fallback_japanese: bool,
    saw_indeterminate_off: bool,
    unanswered: bool,
) -> ImmProbe {
    if fallback_japanese {
        ImmProbe::Japanese { roman_flag: None }
    } else if unanswered {
        ImmProbe::Unanswered
    } else if saw_indeterminate_off {
        ImmProbe::IndeterminateOff
    } else {
        ImmProbe::ExplicitOff
    }
}

fn resolve_imm_with_indicator(
    imm: ImmProbe,
    probe_indicator: impl FnOnce() -> Option<IndicatorImeState>,
) -> Option<Mode> {
    match imm {
        ImmProbe::Japanese { roman_flag } => Some(Mode::Japanese { roman_flag }),
        ImmProbe::ExplicitOff => Some(Mode::Off),
        ImmProbe::Unanswered => None,
        ImmProbe::IndeterminateOff => match probe_indicator() {
            Some(IndicatorImeState::Japanese) => Some(Mode::Japanese { roman_flag: None }),
            Some(IndicatorImeState::Off) | None => Some(Mode::Off),
        },
    }
}

fn probe_ime_imm(focus: Focus, method: LiveIme) -> ImmProbe {
    if focus.hkl as u16 != JAPANESE {
        return ImmProbe::ExplicitOff;
    }
    let mut fallback_japanese = false;
    let mut saw_indeterminate_off = false;
    let mut unanswered = false;
    let mut last_window = ptr::null_mut();
    let targets = match method {
        LiveIme::Auto => [focus.control, focus.foreground],
        LiveIme::Focused => [focus.control, 0],
        LiveIme::Imm => [focus.foreground, 0],
        LiveIme::Always => return ImmProbe::ExplicitOff,
    };
    for handle in targets {
        let hwnd = handle as HWND;
        if hwnd.is_null() {
            continue;
        }
        unsafe {
            let context = ImmGetContext(hwnd);
            if !context.is_null() {
                let open = ImmGetOpenStatus(context) != 0;
                let mut conversion = 0;
                let known =
                    open && ImmGetConversionStatus(context, &mut conversion, ptr::null_mut()) != 0;
                ImmReleaseContext(hwnd, context);
                if known {
                    return match mode_from_conversion(conversion) {
                        Mode::Japanese { roman_flag } => ImmProbe::Japanese { roman_flag },
                        Mode::Off => ImmProbe::ExplicitOff,
                    };
                }
                if open {
                    fallback_japanese = true;
                }
            }
        }
        let window = unsafe { ImmGetDefaultIMEWnd(hwnd) };
        if window.is_null() {
            saw_indeterminate_off = true;
            continue;
        }
        if window == last_window {
            continue;
        }
        last_window = window;
        if let Some(open) = ime_message(window, IMC_GETOPENSTATUS, 0) {
            if open == 0 {
                // Pure-TSF controls without an attached HIMC (such as MS-Office
                // NetUIHWND comment editors) answer 0 for both open status and
                // conversion mode even when Japanese input is active.
                match ime_message(window, IMC_GETCONVERSIONMODE, 0) {
                    Some(0) => saw_indeterminate_off = true,
                    Some(_) => {}
                    None => unanswered = true,
                }
            } else {
                if let Some(conversion) = ime_message(window, IMC_GETCONVERSIONMODE, 0) {
                    return match mode_from_conversion(conversion as u32) {
                        Mode::Japanese { roman_flag } => ImmProbe::Japanese { roman_flag },
                        Mode::Off => ImmProbe::ExplicitOff,
                    };
                }
                fallback_japanese = true;
            }
        } else {
            unanswered = true;
        }
    }
    finalize_imm_probe(fallback_japanese, saw_indeterminate_off, unanswered)
}

fn probe_ime(
    focus: Focus,
    method: LiveIme,
    indicator: &mut Option<TrayImeIndicator>,
) -> Option<Mode> {
    if focus.hkl as u16 != JAPANESE || method == LiveIme::Always {
        return Some(Mode::Off);
    }
    let imm = probe_ime_imm(focus, method);
    resolve_imm_with_indicator(imm, || {
        indicator.get_or_insert_with(TrayImeIndicator::new).probe()
    })
}

fn resolve_ime_probe(
    probed: Option<Mode>,
    previous: ForegroundSample,
    focus: Focus,
    method: LiveIme,
    retries: u8,
) -> Option<Mode> {
    match probed {
        Some(mode) => Some(mode),
        None if retries < MAX_IME_PROBE_RETRIES
            && previous.focus == focus
            && previous.method == method
            && previous.allowed
            && previous.mode != Mode::Off =>
        {
            // Keep the last confirmed mode across brief IME timeouts on the monitor
            // thread. Explicit Off, exclusion or a different target never uses it.
            None
        }
        None => Some(Mode::Off),
    }
}

fn mode_from_conversion(conversion: u32) -> Mode {
    if conversion & IME_CMODE_NATIVE == 0 {
        Mode::Off
    } else {
        Mode::Japanese {
            roman_flag: Some(conversion & IME_CMODE_ROMAN != 0),
        }
    }
}

fn monitor_method(method: &AtomicU32) -> LiveIme {
    match method.load(Relaxed) {
        n if n == LiveIme::Focused as u32 => LiveIme::Focused,
        n if n == LiveIme::Imm as u32 => LiveIme::Imm,
        n if n == LiveIme::Always as u32 => LiveIme::Always,
        _ => LiveIme::Auto,
    }
}

struct Settings {
    selection: Selection,
    ime: LiveIme,
    enabled: bool,
    exclusions: Vec<Rule>,
    shortcuts: crate::shortcuts::Shortcuts,
    help_enabled: bool,
    help_position: crate::layout_help::Position,
    help_duration: Option<Duration>,
}

impl Settings {
    fn live_options(&self) -> LiveOptions {
        LiveOptions {
            ime: self.ime,
            help_enabled: self.help_enabled,
            help_position: self.help_position,
            help_duration: self.help_duration,
            shortcuts: self.shortcuts.clone(),
        }
    }

    fn parse(text: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let (selection, fields) = Selection::settings(text)?;
        let help = crate::layout_help::Options::read(&fields)?;
        let mut config = Self {
            selection,
            ime: LiveIme::Auto,
            enabled: true,
            exclusions: Vec::new(),
            shortcuts: crate::shortcuts::Shortcuts::default(),
            help_enabled: help.enabled,
            help_position: help.position,
            help_duration: help.duration,
        };
        let mut always = false;
        for (key, value, at) in fields {
            if help.skip_field(key) {
                continue;
            }
            if config
                .shortcuts
                .parse(key, value)
                .map_err(|error| format!("{}:{}: {error}", at.line, at.column))?
            {
                continue;
            }
            match (key, value) {
                ("ime", "imm") => always = false,
                ("ime", "always") => always = true,
                ("ime-access", "auto") => config.ime = LiveIme::Auto,
                ("ime-access", "tsf") => config.ime = LiveIme::Focused,
                ("ime-access", "imm") => config.ime = LiveIme::Imm,
                ("enabled", "true") => config.enabled = true,
                ("enabled", "false") => config.enabled = false,
                ("exclude-target", value) => config.exclusions.push(
                    Rule::target(value)
                        .map_err(|error| format!("{}:{}: {error}", at.line, at.column))?,
                ),
                (key, value) => {
                    let rule = Rule::parse(key, value).ok_or_else(|| {
                        format!("{}:{}: unknown setting or value", at.line, at.column)
                    })?;
                    config.exclusions.push(rule);
                }
            }
        }
        if always {
            config.ime = LiveIme::Always;
        }
        config.shortcuts.validate()?;
        Ok(config)
    }
}

enum Output {
    Sequence(Vec<kikyo_core::legacy::KeyStroke>),
    Tap { vk: u16, scan: u16, extended: bool },
}

struct DeferredKey {
    generation: u64,
    native_repeat: bool,
}

struct Runtime {
    has_layout: bool,
    ime_keys_enabled: bool,
    start: Instant,
    typing: Typing,
    help: crate::layout_help::Help,
    context: Context,
    focus: Focus,
    mode: Mode,
    foreground: ForegroundState,
    monitor_wake: Option<Arc<MonitorWake>>,
    sample: ForegroundSample,
    settings: Settings,
    pressed: BTreeSet<Key>,
    virtual_thumbs: BTreeSet<Key>,
    captured_modifiers: BTreeSet<Key>,
    deferred: BTreeMap<Key, DeferredKey>,
    native_editing: BTreeSet<Key>,
    native_shift_letters: BTreeSet<Key>,
    out: Vec<Output>,
    batches_in_flight: usize,
    pending_kana_mark: bool,
    first_output_in_ime_context: bool,
    pointer_hook_available: bool,
}

impl Runtime {
    fn new(settings: Settings, foreground: ForegroundState, planes: Planes) -> Self {
        let context = Context {
            generation: 0,
            enabled: false,
        };
        let mut help = crate::layout_help::Help::default();
        help.index = planes.help.clone();
        help.position = settings.help_position;
        help.result_duration = settings.help_duration;
        Self {
            help,
            start: Instant::now(),
            has_layout: planes.active,
            ime_keys_enabled: false,
            virtual_thumbs: planes.virtual_thumbs.clone(),
            captured_modifiers: BTreeSet::new(),
            typing: Typing::new(planes, context),
            context,
            focus: Focus::default(),
            mode: Mode::Off,
            foreground,
            monitor_wake: None,
            sample: ForegroundSample::default(),
            settings,
            pressed: BTreeSet::new(),
            deferred: BTreeMap::new(),
            native_editing: BTreeSet::new(),
            native_shift_letters: BTreeSet::new(),
            out: Vec::new(),
            batches_in_flight: 0,
            pending_kana_mark: false,
            first_output_in_ime_context: true,
            pointer_hook_available: true,
        }
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }

    fn wake_monitor(&self) {
        if let Some(wake) = &self.monitor_wake {
            wake.wake();
        }
    }

    fn update_context(&mut self, shortcut: bool) {
        let focus = Focus::current();
        if let Ok(sample) = self.foreground.try_read() {
            self.sample = *sample;
        }
        let sample = self.sample;
        if sample.focus != focus || sample.method != self.settings.ime {
            self.wake_monitor();
        }
        self.apply_context(focus, sample, shortcut);
    }

    fn apply_context(&mut self, focus: Focus, sample: ForegroundSample, shortcut: bool) {
        if focus.foreground != self.focus.foreground || focus.control != self.focus.control {
            self.help.cancel();
        }
        let mode = if sample.focus == focus && sample.method == self.settings.ime {
            sample.mode
        } else {
            Mode::Off
        };
        let allowed =
            self.settings.exclusions.is_empty() || (sample.focus == focus && sample.allowed);
        self.ime_keys_enabled =
            self.has_layout && self.settings.enabled && focus.control != 0 && !shortcut && allowed;
        let enabled = self.ime_keys_enabled
            // Some IMEs report native input without the ROMAN bit even in romaji mode.
            // The selected definition determines the output style.
            && (self.settings.ime == LiveIme::Always || mode != Mode::Off);
        // The selected definition determines how Japanese input is sent. A
        // change in the reported ROMAN bit alone must not discard pending input.
        let previous_mode = mem::replace(&mut self.mode, mode);
        let ime_activated = previous_mode == Mode::Off && mode != Mode::Off;
        let ime_deactivated = previous_mode != Mode::Off && mode == Mode::Off;
        if self.focus != focus
            || ime_activated
            || ime_deactivated
            || enabled != self.context.enabled
        {
            if self.focus != focus || ime_activated {
                self.first_output_in_ime_context = true;
            }
            let restore_shift =
                self.focus == focus && ime_activated && !self.context.enabled && enabled;
            let cause = if self.focus != focus {
                "focus_changed"
            } else if !self.has_layout {
                "no_layout"
            } else if !self.settings.enabled {
                "conversion_paused"
            } else if shortcut {
                "shortcut"
            } else if !allowed {
                "excluded_or_target_unverified"
            } else if mode == Mode::Off && self.settings.ime != LiveIme::Always {
                "ime_inactive_or_unverified"
            } else {
                "ime_or_context_changed"
            };
            let discarded = self.out.len();
            self.out.clear();
            self.typing.cancel_layers();
            self.focus = focus;
            self.context = Context {
                generation: self.context.generation.wrapping_add(1),
                enabled,
            };
            self.typing
                .adapter(self.now(), self.context, cause, discarded, 0);
            if restore_shift {
                for key in PHYSICAL_SHIFTS {
                    if self.pressed.contains(&key)
                        && self.typing.is_pinky_shift(key)
                        && !self.captured_modifiers.contains(&key)
                    {
                        // Retire any capture from before the IME became inactive.
                        // Only the recognizer sees these transitions.
                        self.step(Input::Up(key));
                        self.step(Input::Down(key));
                    }
                }
            }
        }
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.help.cancel();
        self.settings.enabled = enabled;
        self.update_context(self.shortcuts_held(None));
        // Synchronize the engine even if the next resident message is a key.
        self.step(Input::Clock);
    }

    fn step(&mut self, input: Input) -> bool {
        let at = self.now();
        let out = &mut self.out;
        self.typing
            .step(at, self.context, input, self.ime_keys_enabled, |strokes| {
                out.push(Output::Sequence(strokes.to_vec()));
            })
    }

    fn replace(&mut self, planes: Planes) {
        self.help.cancel();
        self.help.index = planes.help.clone();
        self.typing.adapter(
            self.now(),
            self.context,
            "layout_replaced",
            self.out.len(),
            0,
        );
        self.out.clear();
        self.has_layout = planes.active;
        self.virtual_thumbs.clone_from(&planes.virtual_thumbs);
        self.context.generation = self.context.generation.wrapping_add(1);
        self.typing.replace(planes);
        if !self.pointer_hook_available {
            self.typing.disable_postfix();
        }
    }

    fn invalidate_sequential_input(&mut self) {
        // Injected input can be a side effect of IME processing the base kana.
        // A pending mark alone does not make it a sequential-layout boundary.
        if self.typing.has_sequential_shifts() {
            self.invalidate_queued_input("sequential_input_invalidated");
        }
    }

    fn invalidate_queued_input(&mut self, cause: &'static str) {
        let discarded = self.out.len();
        self.out.clear();
        self.typing.cancel_layers();
        self.context.generation = self.context.generation.wrapping_add(1);
        self.typing
            .adapter(self.now(), self.context, cause, discarded, 0);
    }

    fn keyboard(&mut self, event: &KBDLLHOOKSTRUCT, up: bool) -> bool {
        let vk = event.vkCode as u16;
        let Some((scan, extended, key)) =
            resolve_hook_key(event.vkCode, event.scanCode, event.flags, || {
                if self.focus.hkl != 0 {
                    self.focus.hkl
                } else {
                    Focus::current().hkl
                }
            })
        else {
            if !up {
                self.invalidate_sequential_input();
            }
            return false;
        };
        let modifier = MODIFIERS.iter().any(|&(_, physical)| physical == key);
        let already_captured = modifier && self.captured_modifiers.contains(&key);
        let candidate = modifier
            && !up
            && !self.pressed.contains(&key)
            && (self.virtual_thumbs.contains(&key) || self.typing.is_ime_key(key));
        let alt_consumed = |key: Key| key.0 & 0x7fff == 0x38;
        let alt_routed = candidate && alt_consumed(key)
            || self.captured_modifiers.iter().copied().any(alt_consumed);
        let shortcut = (modifier && !already_captured && !candidate)
            || (event.flags & LLKHF_ALTDOWN != 0 && !alt_routed)
            || self.shortcuts_held(candidate.then_some(key));
        self.update_context(shortcut);
        if self.help.captures_keys()
            && self
                .help
                .key(key, vk, up, self.pressed.contains(&key), shortcut)
        {
            return true;
        }
        let input = if up {
            Input::Up(key)
        } else if self.pressed.contains(&key) {
            Input::Repeat(key)
        } else {
            Input::Down(key)
        };
        let captured = self.route_key(vk, scan, extended, up, shortcut, candidate);
        if !captured && is_ime_toggle_key(vk, scan, shortcut) {
            self.wake_monitor();
        }
        self.typing.hook(self.now(), self.context, input, captured);
        captured
    }

    fn route_key(
        &mut self,
        vk: u16,
        scan: u16,
        extended: bool,
        up: bool,
        shortcut: bool,
        candidate: bool,
    ) -> bool {
        let extended = physical_extended(scan, extended);
        let key = physical_key(scan, extended);
        let input = if up {
            self.pressed.remove(&key);
            Input::Up(key)
        } else if self.pressed.insert(key) {
            Input::Down(key)
        } else {
            Input::Repeat(key)
        };
        if self.native_editing.contains(&key) {
            if up {
                self.native_editing.remove(&key);
            }
            return false;
        }
        if let Some(deferred) = self.deferred.get(&key) {
            if up {
                self.deferred.remove(&key);
            } else if deferred.generation == self.context.generation
                && !self.typing.suppress_unassigned_repeat(input, self.context)
            {
                if deferred.native_repeat {
                    // The first tap preserves ordering. Once sent, the next
                    // physical repeat starts a native hold through key-up.
                    if self.out.is_empty() && self.batches_in_flight == 0 && !self.pending_kana_mark
                    {
                        self.deferred.remove(&key);
                        self.native_editing.insert(key);
                        return false;
                    }
                    return true;
                }
                self.out.push(Output::Tap { vk, scan, extended });
            }
            return true;
        }
        let output_pending =
            !self.out.is_empty() || self.batches_in_flight != 0 || self.pending_kana_mark;
        let can_pass_shift_letter = !up
            && !shortcut
            && !output_pending
            && (matches!(input, Input::Down(_)) || self.native_shift_letters.contains(&key))
            && (u16::from(b'A')..=u16::from(b'Z')).contains(&vk)
            && self.pressed.iter().any(|&shift| {
                PHYSICAL_SHIFTS.contains(&shift)
                    && self.typing.is_pinky_shift(shift)
                    && !self.captured_modifiers.contains(&shift)
            })
            && !self.typing.has_pending_presses();
        let intercepted = self.step(input);
        if up && self.captured_modifiers.remove(&key) {
            return true;
        }
        if up && self.native_shift_letters.remove(&key) {
            return false;
        }
        // Keep an unchanged shifted letter visible to other keyboard hooks.
        // Reuse the physical Shift state only when there is no older output
        // to deliver and the active Windows keymap agrees with the table.
        if can_pass_shift_letter
            && intercepted
            && matches!(self.out.as_slice(), [Output::Sequence(strokes)]
                if matches!(strokes.as_slice(), [stroke]
                    if stroke.mods == Modifiers::default()
                        && stroke.key == KeySpec::Char(char::from(vk as u8))))
            && shifted_letter_matches(vk, self.focus.hkl)
        {
            self.out.clear();
            self.native_shift_letters.insert(key);
            return false;
        }
        // Keep the physical Shift visible for undefined cells and OS shortcuts.
        if self.typing.is_pinky_shift(key) {
            return false;
        }
        if intercepted {
            if candidate {
                self.captured_modifiers.insert(key);
            }
            return true;
        }
        if candidate {
            // A matching key pressed while conversion is disabled still belongs
            // to the application. Its later key-up must take the same route.
            self.update_context(true);
            return false;
        }
        // Flush pending letters before a physical editing key. If any output is
        // waiting, replay this down in the same SendInput batch after that output.
        let native_editing = matches!(
            vk,
            VK_RETURN | VK_BACK | VK_DELETE | VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN
        );
        let always_defer = matches!(vk, VK_SPACE | VK_TAB);
        if !up && (native_editing || always_defer) {
            self.step(Input::Boundary);
        }
        if vk == VK_SPACE && self.typing.has_pinky_shift() && !output_pending && self.out.is_empty()
        {
            if matches!(input, Input::Down(_)) {
                self.native_editing.insert(key);
            }
            return false;
        }
        if matches!(input, Input::Down(_))
            && (self.context.enabled && always_defer
                || !self.out.is_empty()
                || self.pending_kana_mark
                || native_editing && self.batches_in_flight != 0)
            && !shortcut
            && !matches!(vk, VK_SHIFT | VK_LSHIFT | VK_RSHIFT)
        {
            // Replaying a complete tap avoids leaving a synthesized key held
            // if the target changes before the physical Up.
            self.out.push(Output::Tap { vk, scan, extended });
            self.deferred.insert(
                key,
                DeferredKey {
                    generation: self.context.generation,
                    native_repeat: native_editing,
                },
            );
            return true;
        }
        if native_editing && matches!(input, Input::Down(_)) {
            self.native_editing.insert(key);
        }
        false
    }

    fn shortcuts_held(&self, candidate: Option<Key>) -> bool {
        MODIFIERS.iter().any(|&(vk, key)| {
            Some(key) != candidate
                && !self.captured_modifiers.contains(&key)
                && unsafe { GetAsyncKeyState(i32::from(vk)) < 0 }
        })
    }
}

fn is_ime_toggle_key(vk: u16, scan: u16, shortcut: bool) -> bool {
    matches!(
        vk,
        VK_KANA
            | VK_IME_ON
            | VK_JUNJA
            | VK_FINAL
            | VK_KANJI
            | VK_IME_OFF
            | VK_CONVERT
            | VK_NONCONVERT
            | VK_OEM_AUTO
            | VK_OEM_ENLW
            | VK_OEM_BACKTAB
    ) || (shortcut && scan == 0x29)
}

fn shifted_letter_matches(vk: u16, hkl: usize) -> bool {
    let mapped = unsafe { VkKeyScanExW(vk, hkl as HKL) };
    // An IME handle may not resolve through VkKeyScanExW. A Japanese IME
    // can still consume the original Shift + Latin virtual-key pair.
    mapped == (0x100 | vk) as i16 || (mapped == -1 && hkl as u16 == JAPANESE)
}

unsafe extern "system" fn keyboard_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0
        && matches!(
            wp as u32,
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP
        )
    {
        // WH_KEYBOARD_LL supplies a KBDLLHOOKSTRUCT for these messages.
        let event = unsafe { &*(lp as *const KBDLLHOOKSTRUCT) };
        if event.dwExtraInfo == INJECTED_BATCH_END && event.flags & LLKHF_INJECTED != 0 {
            STATE.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.batches_in_flight = state.batches_in_flight.saturating_sub(1);
                    state.typing.adapter(
                        state.now(),
                        state.context,
                        "injected_batch_seen_by_hook",
                        1,
                        1,
                    );
                }
            });
        } else if recognize_event(event) {
            let up = matches!(wp as u32, WM_KEYUP | WM_SYSKEYUP);
            let (intercepted, ready) = STATE.with(|slot| {
                slot.borrow_mut().as_mut().map_or((false, false), |state| {
                    let intercepted = state.keyboard(event, up);
                    (intercepted, !state.out.is_empty())
                })
            });
            if intercepted || ready {
                unsafe { PostThreadMessageW(MAIN_THREAD.load(Relaxed), WM_INPUT_READY, 0, 0) };
            }
            if intercepted {
                return 1;
            }
        } else if event.flags & LLKHF_INJECTED != 0
            && event.dwExtraInfo != INJECTED_BY_KIKYO
            && matches!(wp as u32, WM_KEYDOWN | WM_SYSKEYDOWN)
        {
            STATE.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.invalidate_sequential_input();
                }
            });
        }
    }
    unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) }
}

unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code >= 0
        && matches!(
            wp as u32,
            WM_LBUTTONDOWN
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
                | WM_XBUTTONDOWN
                | WM_LBUTTONUP
                | WM_RBUTTONUP
                | WM_MBUTTONUP
                | WM_XBUTTONUP
        )
    {
        STATE.with(|slot| {
            if let Some(state) = slot.borrow_mut().as_mut() {
                let button_down = matches!(
                    wp as u32,
                    WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
                );
                if button_down && state.help.cancel() {
                    unsafe { PostThreadMessageW(MAIN_THREAD.load(Relaxed), WM_INPUT_READY, 0, 0) };
                }
                if state.typing.has_sequential_shifts() || (button_down && state.pending_kana_mark)
                {
                    state.invalidate_queued_input("pointer_input");
                }
            }
        });
    }
    unsafe { CallNextHookEx(ptr::null_mut(), code, wp, lp) }
}

fn recognize_event(event: &KBDLLHOOKSTRUCT) -> bool {
    #[cfg(test)]
    {
        let window = TEST_WINDOW.load(Relaxed);
        if window != 0 {
            return event.dwExtraInfo == TEST_INPUT && Focus::current().foreground == window;
        }
    }
    event.dwExtraInfo != INJECTED_BY_KIKYO && event.flags & LLKHF_INJECTED == 0
}

fn key_input(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: INJECTED_BY_KIKYO,
            },
        },
    }
}

fn raw_input(vk: u16, scan: u16, extended: bool, up: bool) -> INPUT {
    let mut flags = if extended { KEYEVENTF_EXTENDEDKEY } else { 0 };
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    if scan == 0 {
        key_input(vk, 0, flags)
    } else {
        key_input(0, scan, flags | KEYEVENTF_SCANCODE)
    }
}

fn append_key(target: &mut Vec<INPUT>, vk: u16, scan: u16, extended: bool) {
    target.push(raw_input(vk, scan, extended, false));
    target.push(raw_input(vk, scan, extended, true));
}

fn append_text(target: &mut Vec<INPUT>, text: &str) {
    for unit in text.encode_utf16() {
        target.push(key_input(0, unit, KEYEVENTF_UNICODE));
        target.push(key_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
    }
}

fn append_modified(
    target: &mut Vec<INPUT>,
    mods: Modifiers,
    vk: u16,
    scan: u16,
    ext: bool,
    explicit_shift: bool,
) {
    // A mapped stroke uses the table's Shift state, while native keys keep
    // the physical state. Release and restore each held side in one batch.
    let released = [VK_LSHIFT, VK_RSHIFT].map(|key| {
        (explicit_shift && !mods.shift && unsafe { GetAsyncKeyState(i32::from(key)) < 0 })
            .then_some(key)
    });
    for key in released.into_iter().flatten() {
        target.push(raw_input(key, 0, false, true));
    }
    let keys = [
        (mods.ctrl, VK_CONTROL),
        (mods.shift, VK_SHIFT),
        (mods.alt, VK_MENU),
        (mods.win, VK_LWIN),
    ];
    let held: Vec<_> = keys
        .into_iter()
        .filter_map(|(required, key)| {
            (required && unsafe { GetAsyncKeyState(i32::from(key)) >= 0 }).then_some(key)
        })
        .collect();
    for &modifier in &held {
        target.push(raw_input(modifier, 0, false, false));
    }
    append_key(target, vk, scan, ext);
    for &modifier in held.iter().rev() {
        target.push(raw_input(modifier, 0, false, true));
    }
    for key in released.into_iter().flatten() {
        target.push(raw_input(key, 0, false, false));
    }
}

fn send_batch(target: Focus, batch: &mut Vec<INPUT>, generation: Option<u64>) -> io::Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    if target == Focus::current()
        && generation.is_none_or(|expected| {
            STATE.with(|slot| {
                slot.borrow()
                    .as_ref()
                    .is_some_and(|state| state.context.generation == expected)
            })
        })
    {
        // SendInput enqueues events. Keep native editing keys behind the batch
        // until its last event reaches the hook, even with an empty out queue.
        batch.last_mut().unwrap().Anonymous.ki.dwExtraInfo = INJECTED_BATCH_END;
        let trace = STATE.with(|slot| {
            let mut state = slot.borrow_mut();
            let state = state.as_mut().unwrap();
            state.batches_in_flight += 1;
            state.typing.delivery_ticket().map(|ticket| {
                let keys = batch
                    .iter()
                    .map(|input| {
                        // This batch contains only keyboard inputs.
                        let key = unsafe { input.Anonymous.ki };
                        crate::diagnostic::WindowsKey {
                            virtual_key: key.wVk,
                            scan_code: key.wScan,
                            flags: key.dwFlags,
                        }
                    })
                    .collect();
                let input = crate::diagnostic::WindowsInput {
                    started_at: state.now(),
                    keys,
                };
                (ticket, state.context.generation, input)
            })
        });
        let count = unsafe {
            if trace.is_some() {
                SetLastError(0);
            }
            SendInput(
                batch.len() as u32,
                batch.as_ptr(),
                mem::size_of::<INPUT>() as i32,
            )
        };
        if let Some((ticket, generation, input)) = trace {
            let os_error = (count != batch.len() as u32)
                .then(|| unsafe { GetLastError() })
                .filter(|code| *code != 0);
            STATE.with(|slot| {
                if let Some(state) = slot.borrow().as_ref() {
                    state.typing.record_delivery(
                        &ticket,
                        crate::diagnostic::Event::Adapter {
                            at: state.now(),
                            generation,
                            status: "send_input".into(),
                            requested: batch.len(),
                            accepted: count as usize,
                            os_error,
                            windows_input: Some(input),
                        },
                    );
                }
            });
        }
        if count != batch.len() as u32 {
            return Err(io::Error::other("SendInput did not accept the full batch"));
        }
    } else {
        record_delivery("focus_changed_before_send", batch.len(), 0);
        STATE.with(|slot| {
            if let Some(state) = slot.borrow_mut().as_mut() {
                state.invalidate_sequential_input();
            }
        });
    }
    batch.clear();
    Ok(())
}

fn record_delivery(status: &'static str, requested: usize, accepted: usize) {
    STATE.with(|slot| {
        if let Some(state) = slot.borrow().as_ref() {
            state
                .typing
                .adapter(state.now(), state.context, status, requested, accepted);
        }
    });
}

fn starts_with_voiced_kana(strokes: &[KeyStroke]) -> bool {
    let [base, mark, ..] = strokes else {
        return false;
    };
    if base.mods != Modifiers::default() || mark.mods != Modifiers::default() {
        return false;
    }
    let base = match base.key {
        KeySpec::Char(base) => base,
        KeySpec::Scancode(0x0d, false) => '^', // US kana へ
        KeySpec::Scancode(0x28, false) => ':', // US kana け
        _ => return false,
    };
    // Kana definitions encode voiced kana as a base key followed by a mark.
    match mark.key {
        KeySpec::Char('@') | KeySpec::Scancode(0x1a, false) => {
            "tgh:bxdrpcqazwsfv2^-4".contains(base)
        }
        KeySpec::Char('[') | KeySpec::Scancode(0x1b, false) => "fv2^-".contains(base),
        _ => false,
    }
}

fn take_initial_kana_base(output: &mut [Output]) -> Option<Output> {
    let Some(Output::Sequence(strokes)) = output.first_mut() else {
        return None;
    };
    starts_with_voiced_kana(strokes).then(|| Output::Sequence(vec![strokes.remove(0)]))
}

fn send_output(
    target: Focus,
    output: &mut Vec<Output>,
    batch: &mut Vec<INPUT>,
    explicit_shift: bool,
    mut flush: impl FnMut(&mut Vec<INPUT>) -> io::Result<()>,
) -> io::Result<()> {
    for item in output.drain(..) {
        match item {
            Output::Tap { vk, scan, extended } => append_key(batch, vk, scan, extended),
            Output::Sequence(strokes) => {
                for stroke in strokes {
                    match stroke.key {
                        KeySpec::Scancode(scan, ext) => {
                            append_modified(batch, stroke.mods, 0, scan, ext, explicit_shift)
                        }
                        KeySpec::VirtualKey(vk) => {
                            append_modified(batch, stroke.mods, vk, 0, false, explicit_shift)
                        }
                        KeySpec::Char(c) => {
                            let value =
                                u16::try_from(u32::from(c)).ok().map_or(-1, |unit| unsafe {
                                    VkKeyScanExW(unit, target.hkl as HKL)
                                });
                            if value == -1 {
                                append_text(batch, c.encode_utf8(&mut [0; 4]));
                            } else {
                                let mut mods = stroke.mods;
                                mods.shift |= value & 0x100 != 0;
                                mods.ctrl |= value & 0x200 != 0;
                                mods.alt |= value & 0x400 != 0;
                                append_modified(
                                    batch,
                                    mods,
                                    value as u16 & 0xff,
                                    0,
                                    false,
                                    explicit_shift,
                                );
                            }
                        }
                        KeySpec::DirectString(text) => append_text(batch, &text),
                        KeySpec::ImeOn | KeySpec::ImeOff => {
                            flush(batch)?;
                            if target == Focus::current() {
                                let open = isize::from(stroke.key == KeySpec::ImeOn);
                                let sent =
                                    ime_message(target.ime_window(), IMC_SETOPENSTATUS, open)
                                        .is_some();
                                if sent {
                                    STATE.with(|slot| {
                                        if let Some(state) = slot.borrow().as_ref() {
                                            state.wake_monitor();
                                        }
                                    });
                                }
                                record_delivery("ime_control_message", 1, usize::from(sent));
                            } else {
                                record_delivery("focus_changed_before_ime_control", 1, 0);
                            }
                        }
                    }
                }
            }
        }
    }
    flush(batch)
}

unsafe extern "system" fn stop_handler(signal: u32) -> i32 {
    if matches!(signal, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
        return unsafe { PostThreadMessageW(MAIN_THREAD.load(Relaxed), WM_STOP, 0, 0) };
    }
    0
}

fn parse_live(text: &str) -> Result<(Selection, LiveOptions), Box<dyn std::error::Error>> {
    let config = Settings::parse(text)?;
    let options = config.live_options();
    Ok((config.selection, options))
}

pub(crate) fn parse_selection(text: &str) -> Result<Selection, Box<dyn std::error::Error>> {
    Ok(parse_live(text)?.0)
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args == [OsStr::new("--help")] {
        println!(
            "Usage: kikyo2 --settings [settings-file]\n       kikyo2 [settings-file]\n       kikyo2 --show-effective [settings-file]\n       kikyo2 --replay-diagnostic <report.json>\n       kikyo2 --migrate-legacy <settings.json> <new-settings.ini>\n       kikyo2 --migrate-statistics <analytics.json> <settings.ini> [map]\n       kikyo2 --login-startup status|disable\n       kikyo2 --login-startup enable [settings-file]\nprofile=shingeta|shingeta-kana|naginata-horizontal|naginata-vertical|shingetsu\nor layout=path-to-layout\nor active-layout=id with [layout.id] sections\nime=imm|always\nime-access=auto|tsf|imm\nexclude-exe=executable-name-or-path\nexclude-class=window-class\nexclude-title=title-fragment"
        );
        return Ok(());
    }
    crate::legacy_startup::check()?;
    let (config, path) = match args.as_slice() {
        [] => {
            let path = crate::settings::default_path()?;
            (
                Settings::parse(&std::fs::read_to_string(&path)?)?,
                Some(path),
            )
        }
        [path] => (
            Settings::parse(&std::fs::read_to_string(Path::new(path))?)?,
            Some(PathBuf::from(path)),
        ),
        _ => return Err("expected one settings filename or --help".into()),
    };
    let _instance = match crate::resident_instance::ResidentInstance::acquire() {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && crate::windows_tray::activate() => {
            return Ok(());
        }
        other => other?,
    };
    run_config(config, path)
}

fn run_config(config: Settings, path: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let (initial, planes, needs_settings) = crate::profile::LiveSnapshot::initial(
        &config.selection,
        path.as_deref(),
        config.live_options(),
    );
    let method = config.ime;
    let has_exclusions = !config.exclusions.is_empty();
    let monitor_needed = path.is_some() || method != LiveIme::Always || has_exclusions;
    let mut exclusions = Exclusions::new(config.exclusions.clone());
    let foreground = ForegroundState::default();
    let monitor_wake = MonitorWake::new().map(Arc::new);
    let enabled = config.enabled;
    let shortcuts = config.shortcuts.clone();
    let mut runtime = Runtime::new(config, foreground.clone(), planes);
    runtime.monitor_wake = monitor_wake.clone();
    if let Some(path) = &path {
        runtime.typing.start_statistics(path);
    }
    STATE.with(|slot| slot.replace(Some(runtime)));

    unsafe {
        let mut message = mem::zeroed::<MSG>();
        PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_NOREMOVE);
        MAIN_THREAD.store(
            windows_sys::Win32::System::Threading::GetCurrentThreadId(),
            Relaxed,
        );
        if SetConsoleCtrlHandler(Some(stop_handler), 1) == 0 {
            let error = io::Error::last_os_error();
            STATE.with(|slot| slot.replace(None));
            return Err(error.into());
        }
        let hook = SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(keyboard_hook),
            GetModuleHandleW(ptr::null()),
            0,
        );
        if hook.is_null() {
            let error = io::Error::last_os_error();
            SetConsoleCtrlHandler(Some(stop_handler), 0);
            STATE.with(|slot| slot.replace(None));
            return Err(error.into());
        }
        let mouse = SetWindowsHookExW(
            WH_MOUSE_LL,
            Some(mouse_hook),
            GetModuleHandleW(ptr::null()),
            0,
        );
        if mouse.is_null() {
            eprintln!(
                "Kikyo2: pointer hook unavailable, postfix shifts disabled: {}",
                io::Error::last_os_error()
            );
            STATE.with(|slot| {
                if let Some(state) = slot.borrow_mut().as_mut() {
                    state.pointer_hook_available = false;
                    state.typing.disable_postfix();
                }
            });
        }
        let ime_method = Arc::new(AtomicU32::new(method as u32));
        let stopping = Arc::new(AtomicBool::new(false));
        let monitor = monitor_needed.then(|| {
            let stopping = stopping.clone();
            let ime_method = ime_method.clone();
            let wake = monitor_wake.clone();
            let main_thread = MAIN_THREAD.load(Relaxed);
            thread::spawn(move || {
                let mut last_published = ForegroundSample::default();
                let mut idle_polls: u32 = 0;
                let mut retries: u8 = 0;
                let mut tray_indicator: Option<TrayImeIndicator> = None;
                let wait_ms = |ms: u32| -> bool {
                    if let Some(wake) = &wake {
                        wake.wait(ms)
                    } else {
                        thread::sleep(Duration::from_millis(u64::from(ms)));
                        false
                    }
                };
                while !stopping.load(Relaxed) {
                    let method = monitor_method(&ime_method);
                    if method == LiveIme::Always && !has_exclusions {
                        retries = 0;
                        let default_sample = ForegroundSample::default();
                        if last_published != default_sample
                            && let Ok(mut sample) = foreground.write()
                        {
                            *sample = default_sample;
                            last_published = default_sample;
                        }
                        wait_ms(40);
                        continue;
                    }
                    let focus = Focus::current();
                    let allowed = exclusions.allows(focus.foreground as HWND);
                    let probed = if allowed {
                        probe_ime(focus, method, &mut tray_indicator)
                    } else {
                        Some(Mode::Off)
                    };
                    let Some(mode) =
                        resolve_ime_probe(probed, last_published, focus, method, retries)
                    else {
                        retries = retries.saturating_add(1);
                        thread::sleep(Duration::from_millis(12));
                        continue;
                    };
                    retries = 0;
                    let next = ForegroundSample {
                        focus,
                        mode,
                        allowed,
                        method,
                    };
                    if next != last_published {
                        idle_polls = 0;
                        if let Ok(mut sample) = foreground.write() {
                            *sample = next;
                            last_published = next;
                            PostThreadMessageW(main_thread, WM_NULL, 0, 0);
                        }
                    } else {
                        idle_polls = idle_polls.saturating_add(1);
                    }
                    let sleep_ms = if idle_polls < 20 {
                        12
                    } else if idle_polls < 60 {
                        24
                    } else {
                        48
                    };
                    if wait_ms(sleep_ms) {
                        idle_polls = 0;
                    }
                }
            })
        });
        let thread_id = MAIN_THREAD.load(Relaxed);
        let layout_label = initial.layout_label.clone();
        let updates = path.clone().map(|path| {
            Updates::watch(path, initial, parse_live, move || {
                PostThreadMessageW(thread_id, WM_NULL, 0, 0);
            })
        });
        let tray = Tray::start(
            MAIN_THREAD.load(Relaxed),
            WM_SET_ENABLED,
            WM_STOP,
            enabled,
            updates.as_ref().map(Updates::tray_sender),
            path.clone(),
        );
        if let Err(error) = &tray {
            eprintln!("Kikyo2: could not create the notification area window: {error}");
        } else if let Ok(tray) = &tray {
            tray.set_layout_label(layout_label);
            if needs_settings {
                crate::windows_tray::activate();
            }
        }
        eprintln!("Kikyo2 running. Ctrl+C to stop.");
        let mut registered = RegisteredHotkeys::default();
        for (action, shortcut) in hotkey_bindings(&shortcuts, updates.is_some()) {
            match register_hotkey(&registered.0, action, shortcut) {
                Ok(binding) => registered.0.push(binding),
                Err(error) => eprintln!("Kikyo2: {error}"),
            }
        }
        let result = event_loop(
            updates.as_ref(),
            &ime_method,
            tray.as_ref().ok(),
            &mut registered,
        );
        drop(registered);
        stopping.store(true, Relaxed);
        if let Some(wake) = &monitor_wake {
            wake.wake();
        }
        UnhookWindowsHookEx(hook);
        if !mouse.is_null() {
            UnhookWindowsHookEx(mouse);
        }
        SetConsoleCtrlHandler(Some(stop_handler), 0);
        drop(tray);
        if let Some(monitor) = monitor {
            // A same-process window may be servicing a synchronous caption query.
            while !monitor.is_finished() {
                MsgWaitForMultipleObjectsEx(0, ptr::null(), 10, QS_SENDMESSAGE, 0);
                PeekMessageW(
                    &mut message,
                    ptr::null_mut(),
                    0,
                    0,
                    PM_NOREMOVE | PM_QS_SENDMESSAGE,
                );
            }
            let _ = monitor.join();
        }
        STATE.with(|slot| slot.replace(None));
        result
    }
}

#[derive(Clone)]
struct RegisteredHotkey {
    id: i32,
    action: Action,
    shortcut: Shortcut,
}

#[derive(Default)]
struct RegisteredHotkeys(Vec<RegisteredHotkey>);

fn hotkey_bindings(
    shortcuts: &Shortcuts,
    can_switch: bool,
) -> impl Iterator<Item = (Action, &Shortcut)> {
    shortcuts
        .bindings()
        .filter(move |(action, _)| can_switch || *action != Action::Next)
}

fn hotkey_modifiers(shortcut: &Shortcut) -> u32 {
    let mods = shortcut.modifiers;
    (u32::from(mods.ctrl) * MOD_CONTROL)
        | (u32::from(mods.alt) * MOD_ALT)
        | (u32::from(mods.shift) * MOD_SHIFT)
        | (u32::from(mods.win) * MOD_WIN)
}

fn register_hotkey(
    occupied: &[RegisteredHotkey],
    action: Action,
    shortcut: &Shortcut,
) -> io::Result<RegisteredHotkey> {
    let id = (HOTKEY_BASE..)
        .find(|id| occupied.iter().all(|binding| binding.id != *id))
        .unwrap();
    let registered = unsafe {
        RegisterHotKey(
            ptr::null_mut(),
            id,
            hotkey_modifiers(shortcut) | MOD_NOREPEAT,
            shortcut.key.into(),
        )
    };
    if registered == 0 {
        return Err(io::Error::other(format!(
            "{}: {}",
            action.setting(),
            io::Error::last_os_error()
        )));
    }
    Ok(RegisteredHotkey {
        id,
        action,
        shortcut: shortcut.clone(),
    })
}

fn unregister_hotkey(id: i32) {
    unsafe { UnregisterHotKey(ptr::null_mut(), id) };
}

impl RegisteredHotkeys {
    fn update(&mut self, desired: &Shortcuts) -> io::Result<()> {
        // Keep old registrations until every new key has been acquired. Reuse IDs
        // by chord so two actions can exchange their keys in a single save.
        let mut occupied = self.0.clone();
        let mut next = Vec::new();
        for (action, shortcut) in hotkey_bindings(desired, true) {
            let binding = if let Some(current) = self.0.iter().find(|old| old.shortcut == *shortcut)
            {
                RegisteredHotkey {
                    action,
                    ..current.clone()
                }
            } else {
                match register_hotkey(&occupied, action, shortcut) {
                    Ok(binding) => {
                        occupied.push(binding.clone());
                        binding
                    }
                    Err(error) => {
                        for staged in &occupied[self.0.len()..] {
                            unregister_hotkey(staged.id);
                        }
                        return Err(error);
                    }
                }
            };
            next.push(binding);
        }
        for old in &self.0 {
            if next.iter().all(|binding| binding.id != old.id) {
                unregister_hotkey(old.id);
            }
        }
        self.0 = next;
        Ok(())
    }

    fn disable_layout_help(&mut self) {
        self.0.retain(|binding| {
            if binding.action == Action::LayoutHelp {
                unregister_hotkey(binding.id);
                false
            } else {
                true
            }
        });
    }

    fn action(&self, message: &MSG) -> Option<Action> {
        self.0
            .iter()
            .find(|binding| {
                let packed = message.lParam as u32;
                message.wParam == binding.id as usize
                    && packed >> 16 == u32::from(binding.shortcut.key)
                    && (packed & 0xffff & !MOD_NOREPEAT) == hotkey_modifiers(&binding.shortcut)
            })
            .map(|binding| binding.action)
    }
}

impl Drop for RegisteredHotkeys {
    fn drop(&mut self) {
        for binding in &self.0 {
            unregister_hotkey(binding.id);
        }
    }
}

fn event_loop(
    updates: Option<&Updates>,
    ime_method: &AtomicU32,
    tray: Option<&Tray>,
    shortcuts: &mut RegisteredHotkeys,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut message = unsafe { mem::zeroed::<MSG>() };
    let mut output = Vec::new();
    let mut batch = Vec::new();
    let mut pending_mark: Option<(Instant, u64)> = None;
    loop {
        while unsafe { PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if matches!(message.message, WM_QUIT | WM_STOP) {
                return Ok(());
            }
            if message.hwnd.is_null() && message.message == WM_HOTKEY {
                match shortcuts.action(&message) {
                    Some(Action::Next) => {
                        if let Some(updates) = updates {
                            updates.request_next();
                        }
                    }
                    Some(Action::Toggle) => {
                        if !tray.is_some_and(Tray::toggle) {
                            STATE.with(|slot| {
                                let mut slot = slot.borrow_mut();
                                let state = slot.as_mut().unwrap();
                                state.set_enabled(!state.settings.enabled);
                            });
                        }
                    }
                    Some(Action::LayoutHelp) => {
                        STATE.with(|slot| {
                            let mut slot = slot.borrow_mut();
                            let state = slot.as_mut().unwrap();
                            // WM_HOTKEY confirms a shortcut even if its modifiers have
                            // already been released by the time we handle the message.
                            state.update_context(true);
                            state.step(Input::Clock);
                            let allowed = state.settings.exclusions.is_empty()
                                || (state.sample.focus == state.focus && state.sample.allowed);
                            if state.settings.help_enabled
                                && state.settings.enabled
                                && state.has_layout
                                && allowed
                            {
                                state.help.start(
                                    state.focus.foreground,
                                    (message.lParam as usize >> 16) as u16,
                                );
                            }
                        });
                    }
                    Some(Action::Settings) => {
                        crate::windows_tray::activate();
                    }
                    _ => (),
                }
                continue;
            }
            if message.hwnd.is_null() && message.message == WM_SET_ENABLED {
                STATE.with(|slot| {
                    slot.borrow_mut()
                        .as_mut()
                        .unwrap()
                        .set_enabled(message.wParam != 0)
                });
                continue;
            }
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        let pending = updates.and_then(Updates::latest).and_then(Result::ok);
        let (focus, mut wait, explicit_shift, generation, base, send, release_pending) = STATE
            .with(|slot| {
                let mut slot = slot.borrow_mut();
                let state = slot.as_mut().unwrap();
                if let Some(update) = pending {
                    if let Err(error) = shortcuts.update(&update.options.shortcuts) {
                        if !update.options.help_enabled {
                            shortcuts.disable_layout_help();
                        }
                        eprintln!("Kikyo2: {error}");
                        if let Some(tray) = tray {
                            tray.notify_hotkey_error(&error.to_string());
                        }
                    }
                    state.settings.ime = update.options.ime;
                    ime_method.store(update.options.ime as u32, Relaxed);
                    state.wake_monitor();
                    state.settings.help_enabled = update.options.help_enabled;
                    state.help.position = update.options.help_position;
                    state.help.result_duration = update.options.help_duration;
                    state.replace(update.planes);
                    if let Some(tray) = tray {
                        tray.set_layout_label(update.layout_label);
                    }
                }
                state.update_context(state.shortcuts_held(None));
                state.step(Input::Clock);
                let mut wait = state.typing.next_deadline().map_or(u32::MAX, |deadline| {
                    deadline
                        .saturating_sub(state.now())
                        .div_ceil(1000)
                        .min(u64::from(u32::MAX - 1)) as u32
                });
                wait = wait.min(state.help.update(state.focus.foreground as HWND));
                let mut release_pending = false;
                if let Some((due, generation)) = pending_mark {
                    if state.context.generation != generation {
                        pending_mark = None;
                        let discarded = output.len();
                        output.clear();
                        state.pending_kana_mark = false;
                        state.typing.adapter(
                            state.now(),
                            state.context,
                            "initial_kana_context_changed",
                            discarded,
                            0,
                        );
                    } else if let Some(remaining) = due.checked_duration_since(Instant::now()) {
                        wait = wait.min(remaining.as_micros().div_ceil(1000) as u32);
                        return (state.focus, wait, false, None, None, false, false);
                    } else {
                        pending_mark = None;
                        release_pending = true;
                        output.append(&mut state.out);
                    }
                }
                if !release_pending && !state.out.is_empty() {
                    mem::swap(&mut output, &mut state.out);
                }
                let base = (!output.is_empty()
                    && mem::take(&mut state.first_output_in_ime_context)
                    && state.pointer_hook_available
                    && matches!(
                        state.mode,
                        Mode::Japanese {
                            roman_flag: None | Some(false)
                        }
                    ))
                .then(|| take_initial_kana_base(&mut output))
                .flatten();
                if base.is_some() {
                    // Keep new input behind the pending mark even after the base reaches the hook.
                    state.pending_kana_mark = true;
                }
                (
                    state.focus,
                    wait,
                    state.typing.has_pinky_shift(),
                    (base.is_some() || release_pending || state.typing.has_sequential_shifts())
                        .then_some(state.context.generation),
                    base,
                    true,
                    release_pending,
                )
            });
        if let Some(base) = base {
            send_output(
                focus,
                &mut vec![base],
                &mut batch,
                explicit_shift,
                |batch| send_batch(focus, batch, generation),
            )?;
            pending_mark = Some((
                Instant::now() + INITIAL_KANA_MARK_DELAY,
                generation.unwrap(),
            ));
            wait = wait.min(INITIAL_KANA_MARK_DELAY.as_millis() as u32);
        } else if send {
            let sent = send_output(focus, &mut output, &mut batch, explicit_shift, |batch| {
                send_batch(focus, batch, generation)
            });
            if release_pending {
                STATE.with(|slot| slot.borrow_mut().as_mut().unwrap().pending_kana_mark = false);
            }
            sent?;
        }
        let status = unsafe {
            MsgWaitForMultipleObjectsEx(0, ptr::null(), wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
        };
        if status == WAIT_FAILED {
            return Err(io::Error::last_os_error().into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_ime_enables_the_selected_definition_with_or_without_the_roman_bit() {
        let focus = Focus {
            foreground: 1,
            control: 2,
            hkl: JAPANESE.into(),
        };
        for profile in ["shingeta", "shingeta-kana"] {
            let mut state = test_runtime(Settings::parse(&format!("profile={profile}")).unwrap());
            for conversion in [0, IME_CMODE_NATIVE, IME_CMODE_NATIVE | IME_CMODE_ROMAN, 8] {
                let sample = ForegroundSample {
                    focus,
                    mode: mode_from_conversion(conversion),
                    allowed: true,
                    method: LiveIme::Auto,
                };
                state.apply_context(focus, sample, false);
                assert_eq!(state.context.enabled, conversion & IME_CMODE_NATIVE != 0);
            }
        }
    }

    #[test]
    fn ime_access_policy_keeps_legacy_default_and_rejects_samples_from_the_previous_method() {
        assert_eq!(parse_live("ime=imm").unwrap().1.ime, LiveIme::Auto);
        assert_eq!(parse_live("ime-access=imm").unwrap().1.ime, LiveIme::Imm);
        assert_eq!(
            parse_live("ime-access=tsf").unwrap().1.ime,
            LiveIme::Focused
        );
        assert_eq!(
            parse_live("ime=always\nime-access=imm").unwrap().1.ime,
            LiveIme::Always
        );
        assert!(parse_live("ime-access=unknown").is_err());
        let mut state = test_runtime(Settings::parse("ime-access=tsf").unwrap());
        let focus = Focus {
            foreground: 1,
            control: 2,
            hkl: JAPANESE.into(),
        };
        let mut sample = ForegroundSample {
            focus,
            mode: mode_from_conversion(IME_CMODE_NATIVE),
            allowed: true,
            method: LiveIme::Auto,
        };
        state.apply_context(focus, sample, false);
        assert!(!state.context.enabled);
        sample.method = LiveIme::Focused;
        state.apply_context(focus, sample, false);
        assert!(state.context.enabled);
    }

    fn test_runtime(settings: Settings) -> Runtime {
        let selection = if settings.selection.has_layout() {
            settings.selection.clone()
        } else {
            Selection::settings("profile=shingeta").unwrap().0
        };
        let planes = selection.read(None).unwrap().compile().unwrap();
        Runtime::new(settings, ForegroundState::default(), planes)
    }

    #[test]
    fn shingeta_keeps_converting_during_brief_unanswered_ime_probes() {
        let focus = Focus {
            foreground: 1,
            control: 2,
            hkl: JAPANESE.into(),
        };
        let previous = ForegroundSample {
            focus,
            mode: mode_from_conversion(IME_CMODE_NATIVE),
            allowed: true,
            method: LiveIme::Auto,
        };
        let mut state = shingeta_fixed_runtime();
        state.apply_context(focus, previous, false);
        for retry in 0..MAX_IME_PROBE_RETRIES {
            assert_eq!(
                resolve_ime_probe(None, previous, focus, previous.method, retry),
                None,
                "retry {retry}"
            );
        }
        // No replacement sample is published while the monitor retries.
        assert!(state.route_key(b'K'.into(), 0x25, false, false, false, false));
        assert!(state.route_key(b'K'.into(), 0x25, false, true, false, false));
        assert!(matches!(&state.out[..], [Output::Sequence(strokes)]
            if matches!(&strokes[..], [stroke] if stroke.key == KeySpec::Char('i'))));

        // Auto mode with one target reporting Off and another timing out stays retryable.
        assert_eq!(finalize_imm_probe(false, false, true), ImmProbe::Unanswered);
        assert_eq!(finalize_imm_probe(false, true, true), ImmProbe::Unanswered);
        assert_eq!(
            finalize_imm_probe(false, false, false),
            ImmProbe::ExplicitOff
        );
        assert_eq!(
            finalize_imm_probe(false, true, false),
            ImmProbe::IndeterminateOff
        );
        assert_eq!(
            finalize_imm_probe(true, true, true),
            ImmProbe::Japanese { roman_flag: None }
        );
        assert_eq!(
            resolve_imm_with_indicator(ImmProbe::Unanswered, || unreachable!()),
            None
        );
        assert_eq!(
            resolve_imm_with_indicator(ImmProbe::ExplicitOff, || unreachable!()),
            Some(Mode::Off)
        );
        assert_eq!(
            resolve_imm_with_indicator(ImmProbe::Japanese { roman_flag: None }, || unreachable!()),
            Some(Mode::Japanese { roman_flag: None })
        );

        let wake = MonitorWake::new().unwrap();
        assert!(!wake.wait(0));
        wake.wake();
        assert!(wake.wait(50));
        assert!(!wake.wait(0));

        for (probed, target, method, retries) in [
            (None, focus, previous.method, MAX_IME_PROBE_RETRIES),
            (Some(Mode::Off), focus, previous.method, 0),
            (
                None,
                Focus {
                    control: 3,
                    ..focus
                },
                previous.method,
                0,
            ),
            (None, focus, LiveIme::Focused, 0),
        ] {
            let mode = resolve_ime_probe(probed, previous, target, method, retries).unwrap();
            assert_eq!(mode, Mode::Off);
        }
        state.apply_context(
            focus,
            ForegroundSample {
                mode: Mode::Off,
                ..previous
            },
            false,
        );
        assert!(!state.route_key(b'K'.into(), 0x25, false, false, false, false));
        assert!(!state.route_key(b'K'.into(), 0x25, false, true, false, false));
    }

    #[test]
    fn pure_tsf_indeterminate_off_uses_tray_indicator_fallback() {
        // Simulates MS-Office NetUIHWND comment editor: IMM reports open=0 and conv=0
        // (ImmProbe::IndeterminateOff), while the taskbar indicator reflects the real TSF mode.
        assert_eq!(
            resolve_imm_with_indicator(ImmProbe::IndeterminateOff, || {
                Some(IndicatorImeState::Japanese)
            }),
            Some(Mode::Japanese { roman_flag: None })
        );
        assert_eq!(
            resolve_imm_with_indicator(ImmProbe::IndeterminateOff, || {
                Some(IndicatorImeState::Off)
            }),
            Some(Mode::Off)
        );
        assert_eq!(
            resolve_imm_with_indicator(ImmProbe::IndeterminateOff, || None),
            Some(Mode::Off)
        );

        let focus = Focus {
            foreground: 100,
            control: 101,
            hkl: JAPANESE.into(),
        };
        let mut state = shingeta_fixed_runtime();
        let active_mode = resolve_imm_with_indicator(ImmProbe::IndeterminateOff, || {
            Some(IndicatorImeState::Japanese)
        })
        .unwrap();
        state.apply_context(
            focus,
            ForegroundSample {
                focus,
                mode: active_mode,
                allowed: true,
                method: LiveIme::Auto,
            },
            false,
        );
        assert!(state.context.enabled);
        assert!(state.route_key(b'K'.into(), 0x25, false, false, false, false));
        assert!(state.route_key(b'K'.into(), 0x25, false, true, false, false));
        assert!(matches!(&state.out[..], [Output::Sequence(strokes)]
            if matches!(&strokes[..], [stroke] if stroke.key == KeySpec::Char('i'))));
        state.out.clear();

        let off_mode =
            resolve_imm_with_indicator(ImmProbe::IndeterminateOff, || Some(IndicatorImeState::Off))
                .unwrap();
        state.apply_context(
            focus,
            ForegroundSample {
                focus,
                mode: off_mode,
                allowed: true,
                method: LiveIme::Auto,
            },
            false,
        );
        assert!(!state.context.enabled);
        assert!(!state.route_key(b'K'.into(), 0x25, false, false, false, false));
        assert!(!state.route_key(b'K'.into(), 0x25, false, true, false, false));
    }

    #[test]
    fn shingeta_preserves_output_when_ime_roman_flag_changes() {
        let mut state = shingeta_fixed_runtime();
        let focus = Focus {
            control: 2,
            hkl: JAPANESE.into(),
            ..Focus::default()
        };
        let mut sample = ForegroundSample {
            focus,
            mode: mode_from_conversion(IME_CMODE_NATIVE | IME_CMODE_ROMAN),
            allowed: true,
            method: LiveIme::Auto,
        };
        state.apply_context(focus, sample, false);
        let generation = state.context.generation;
        let j = physical_key(0x24, false);
        let step = |state: &mut Runtime, at, input| {
            state.typing.step(
                at,
                state.context,
                input,
                state.ime_keys_enabled,
                |strokes| {
                    state.out.push(Output::Sequence(strokes.to_vec()));
                },
            )
        };
        assert!(step(&mut state, 1_000, Input::Down(j)));
        assert!(step(&mut state, 10_000, Input::Up(j)));
        assert!(step(&mut state, 20_000, Input::Down(j)));
        assert_eq!(state.out.len(), 1);
        for roman_flag in [None, Some(false), Some(true)] {
            sample.mode = Mode::Japanese { roman_flag };
            state.apply_context(focus, sample, false);
            assert_eq!(state.context.generation, generation);
            assert_eq!(state.mode, sample.mode);
            assert_eq!(state.out.len(), 1);
        }
        assert!(step(&mut state, 30_000, Input::Up(j)));
        assert_eq!(state.out.len(), 2);
        sample.mode = Mode::Off;
        state.apply_context(focus, sample, false);
        assert!(state.out.is_empty());
        assert!(!state.context.enabled);
    }

    #[test]
    fn shingetsu_pointer_change_discards_queued_replacement_and_target() {
        let mut state = test_runtime(Settings::parse("profile=shingetsu\nime=always").unwrap());
        state.context.enabled = true;
        let a = physical_key(0x1e, false);
        let l = physical_key(0x26, false);
        assert!(state.step(Input::Down(a)));
        assert!(state.step(Input::Up(a)));
        assert!(state.step(Input::Down(l)));
        assert!(matches!(state.out.last(), Some(Output::Sequence(strokes))
            if strokes.first().is_some_and(|stroke| stroke.key == KeySpec::VirtualKey(VK_BACK))));
        state.invalidate_sequential_input();
        assert!(state.out.is_empty());
        assert!(state.step(Input::Up(l)));
        assert!(state.step(Input::Down(l)));
        assert!(state.out.is_empty());
    }

    #[test]
    fn windows_us_kana_output_queues_us_scancodes() {
        use kikyo_core::legacy::{Cell, Document, new_us_101};

        let doc = Document::from_bytes("[かなシフト無し]\nろ,ー,ぺ,｀\n".as_bytes(), &new_us_101())
            .unwrap();
        let cells = &doc.section("かなシフト無し").unwrap().planes[0].cells;
        let mut output: Vec<_> = cells
            .iter()
            .map(|cell| {
                let Cell::Sequence(strokes) = &cell.value else {
                    panic!("expected a kana key sequence");
                };
                Output::Sequence(strokes.clone())
            })
            .collect();
        assert!(take_initial_kana_base(&mut output[2..]).is_some());
        let mut batch = Vec::new();
        send_output(Focus::default(), &mut output, &mut batch, false, |batch| {
            let scans: Vec<_> = batch
                .iter()
                .map(|input| unsafe { input.Anonymous.ki })
                .filter(|key| {
                    key.dwFlags & KEYEVENTF_SCANCODE != 0 && key.dwFlags & KEYEVENTF_KEYUP == 0
                })
                .map(|key| key.wScan)
                .collect();
            assert_eq!(scans, [0x29, 0x0c, 0x1b, 0x29, 0x43]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn first_shingeta_kana_chord_after_ime_reopens_keeps_the_base_before_the_mark() {
        let settings = Settings::parse(concat!(
            "active-layout=test\n[layout.test]\nprofile=shingeta-kana\n",
            "override.timing.mode=fixed\n",
            "override.timing.max_skew_ms=45\n",
            "override.timing.min_overlap_ms=12\n",
        ))
        .unwrap();
        let mut state = test_runtime(settings);
        let previous = Focus {
            foreground: 1,
            control: 2,
            hkl: JAPANESE.into(),
        };
        let target = Focus {
            foreground: 3,
            control: 4,
            ..previous
        };
        let mut sample = ForegroundSample {
            focus: previous,
            allowed: true,
            mode: mode_from_conversion(IME_CMODE_NATIVE),
            method: LiveIme::Auto,
        };
        state.apply_context(previous, sample, false);
        sample.focus = target;
        state.apply_context(target, sample, false);
        assert!(mem::take(&mut state.first_output_in_ime_context));
        let kana_mode = sample.mode;
        sample.mode = Mode::Off;
        state.apply_context(target, sample, false);
        assert!(!state.context.enabled);
        sample.mode = kana_mode;
        state.apply_context(target, sample, false);
        assert!(state.context.enabled);
        assert!(state.first_output_in_ime_context);

        let w = physical_key(0x11, false);
        let o = physical_key(0x18, false);
        for (at, input) in [
            (1_000, Input::Down(w)),
            (11_000, Input::Down(o)),
            (45_000, Input::Up(w)),
            (55_000, Input::Up(o)),
        ] {
            assert!(state.typing.step(
                at,
                state.context,
                input,
                state.ime_keys_enabled,
                |strokes| state.out.push(Output::Sequence(strokes.to_vec())),
            ));
        }
        let [Output::Sequence(strokes)] = state.out.as_slice() else {
            panic!("expected a single kana chord");
        };
        assert_eq!(
            strokes.iter().map(|stroke| &stroke.key).collect::<Vec<_>>(),
            [
                &KeySpec::Char('d'),
                &KeySpec::Char('@'),
                &KeySpec::Char('8')
            ]
        );
        assert!(!strokes[0].mods.shift);
        assert!(!strokes[1].mods.shift);
        assert!(strokes[2].mods.shift);
        assert!(starts_with_voiced_kana(strokes));

        let mut batch = Vec::new();
        let mut batch_sizes = Vec::new();
        for separate in [false, true] {
            let mut output = vec![Output::Sequence(strokes.clone())];
            let focus = Focus {
                hkl: unsafe { GetKeyboardLayout(0) } as usize,
                ..target
            };
            let base = separate.then(|| take_initial_kana_base(&mut output).unwrap());
            let mut flush = |batch: &mut Vec<INPUT>| {
                batch_sizes.push(batch.len());
                batch.clear();
                Ok(())
            };
            if let Some(base) = base {
                send_output(focus, &mut vec![base], &mut batch, false, &mut flush).unwrap();
            }
            send_output(focus, &mut output, &mut batch, false, &mut flush).unwrap();
        }
        assert_eq!(batch_sizes.len(), 3);
        assert_eq!(batch_sizes[1], 2);
        assert_eq!(batch_sizes[0], batch_sizes[1] + batch_sizes[2]);

        state.pending_kana_mark = true;
        let generation = state.context.generation;
        state.invalidate_sequential_input();
        assert_eq!(state.context.generation, generation);

        state.invalidate_queued_input("pointer_input");
        assert_ne!(state.context.generation, generation);
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    fn shingeta_fixed_runtime() -> Runtime {
        let settings = Settings::parse(concat!(
            "active-layout=test\n[layout.test]\nprofile=shingeta\n",
            "override.character.continuous=false\n",
            "override.timing.mode=fixed\n",
            "override.timing.max_skew_ms=45\n",
            "override.timing.min_overlap_ms=12\n",
        ))
        .unwrap();
        test_runtime(settings)
    }

    #[test]
    fn shingeta_shift_letters_and_space_reach_other_hooks_as_physical_keys() {
        let focus = Focus {
            control: 2,
            hkl: 0xe001_0411,
            ..Focus::default()
        };
        let mut state = shingeta_fixed_runtime();
        state.apply_context(
            focus,
            ForegroundSample {
                focus,
                mode: mode_from_conversion(IME_CMODE_NATIVE | IME_CMODE_ROMAN),
                allowed: true,
                method: LiveIme::Auto,
            },
            false,
        );
        assert!(state.context.enabled);
        for (vk, scan) in [(VK_LSHIFT, 0x2a), (VK_RSHIFT, 0x36)] {
            let keys = [
                (vk, scan, false),
                (b'J'.into(), 0x24, false),
                (b'J'.into(), 0x24, true),
                (b'A'.into(), 0x1e, false),
                (b'A'.into(), 0x1e, true),
                (b'P'.into(), 0x19, false),
                (b'P'.into(), 0x19, true),
                (b'A'.into(), 0x1e, false),
                (b'A'.into(), 0x1e, true),
                (b'N'.into(), 0x31, false),
                (b'N'.into(), 0x31, true),
                (vk, scan, true),
                (VK_SPACE, 0x39, false),
                (VK_SPACE, 0x39, true),
                (vk, scan, false),
                (b'A'.into(), 0x1e, false),
                (b'A'.into(), 0x1e, true),
                (b'I'.into(), 0x17, false),
                (b'I'.into(), 0x17, true),
                (vk, scan, true),
            ];
            for (key, scan, up) in keys {
                assert!(
                    !state.route_key(key, scan, false, up, false, false),
                    "{key:#x} up={up}"
                );
                assert!(state.out.is_empty());
            }
        }
        assert!(state.pressed.is_empty());
        assert!(state.native_shift_letters.is_empty());
        assert!(state.native_editing.is_empty());
    }

    #[test]
    fn shingeta_restores_shift_held_when_ime_becomes_active() {
        let focus = Focus {
            control: 2,
            hkl: 0xe001_0411,
            ..Focus::default()
        };
        let mut state = shingeta_fixed_runtime();
        let mut sample = ForegroundSample {
            focus,
            mode: mode_from_conversion(IME_CMODE_NATIVE | IME_CMODE_ROMAN),
            allowed: true,
            method: LiveIme::Auto,
        };
        let pass = |state: &mut Runtime, vk, scan, up| {
            assert!(
                !state.route_key(vk, scan, false, up, false, false),
                "{vk:#x} up={up}"
            );
            assert!(
                state.out.is_empty(),
                "unexpected output for {vk:#x} up={up}"
            );
        };

        // The failing JAPAN AI attempt from the diagnostic, through A.
        state.apply_context(focus, sample, false);
        pass(&mut state, VK_LSHIFT, 0x2a, false);
        pass(&mut state, b'J'.into(), 0x24, false);
        sample.mode = Mode::Off;
        state.apply_context(focus, sample, false);
        for (vk, scan, up) in [
            (b'A'.into(), 0x1e, false),
            (b'J'.into(), 0x24, true),
            (b'A'.into(), 0x1e, true),
            (b'P'.into(), 0x19, false),
            (b'A'.into(), 0x1e, false),
            (b'P'.into(), 0x19, true),
            (b'A'.into(), 0x1e, true),
            (b'N'.into(), 0x31, false),
            (b'N'.into(), 0x31, true),
            (VK_LSHIFT, 0x2a, true),
            (VK_SPACE, 0x39, false),
            (VK_SPACE, 0x39, true),
            (VK_LSHIFT, 0x2a, false),
        ] {
            pass(&mut state, vk, scan, up);
        }
        sample.mode = mode_from_conversion(IME_CMODE_NATIVE | IME_CMODE_ROMAN);
        state.apply_context(focus, sample, false);
        pass(&mut state, b'A'.into(), 0x1e, false);
        pass(&mut state, b'A'.into(), 0x1e, true);
        pass(&mut state, VK_LSHIFT, 0x2a, true);
        assert!(state.pressed.is_empty());
        assert!(state.native_shift_letters.is_empty());
    }

    fn layout_runtime(layout: &str) -> Runtime {
        let planes = crate::profile::Snapshot::File {
            path: "pinky.kky".into(),
            bytes: layout.as_bytes().to_vec(),
        }
        .compile()
        .unwrap();
        Runtime::new(
            Settings::parse("ime=always").unwrap(),
            ForegroundState::default(),
            planes,
        )
    }

    fn output_keys(output: &[Output]) -> Vec<KeySpec> {
        output
            .iter()
            .flat_map(|item| match item {
                Output::Sequence(strokes) => {
                    strokes.iter().map(|stroke| stroke.key.clone()).collect()
                }
                Output::Tap { .. } => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn extended_shift_flag_selects_pinky_plane_for_romaji_and_kana() {
        let cases = [
            (
                "romaji",
                "[ローマ字シフト無し]\na,b\n[ローマ字小指シフト]\nc,d\n",
                vec![KeySpec::Char('d')],
                vec![KeySpec::Char('b')],
            ),
            (
                "kana",
                "[かなシフト無し]\nあ,い\n[かな小指シフト]\nう,え\n",
                vec![KeySpec::Char('5')],
                vec![KeySpec::Char('e')],
            ),
        ];
        let focus = Focus {
            foreground: 10,
            control: 11,
            hkl: JAPANESE as usize,
        };
        let sample = ForegroundSample {
            focus,
            mode: Mode::Japanese {
                roman_flag: Some(false),
            },
            allowed: true,
            method: LiveIme::Always,
        };
        for (label, layout, shifted_expected, base_expected) in cases {
            for (shift_vk, shift_scan, down_ext, up_ext) in [
                (VK_LSHIFT, 0x2a, false, false),
                (VK_LSHIFT, 0x2a, true, true),
                (VK_RSHIFT, 0x36, false, false),
                (VK_RSHIFT, 0x36, true, true),
                (VK_RSHIFT, 0x36, true, false),
                (VK_RSHIFT, 0x36, false, true),
            ] {
                let mut runtime = layout_runtime(layout);
                runtime.apply_context(focus, sample, false);
                let shift = physical_key(shift_scan, false);

                assert!(
                    !runtime.route_key(shift_vk, shift_scan, down_ext, false, false, false),
                    "{label}: shift down vk={shift_vk:#x} scan={shift_scan:#x} ext={down_ext}"
                );
                assert!(runtime.pressed.contains(&shift));
                assert!(!runtime.pressed.contains(&physical_key(shift_scan, true)));
                assert!(runtime.out.is_empty());

                assert!(runtime.route_key(u16::from(b'2'), 0x03, false, false, false, false));
                assert_eq!(
                    output_keys(&runtime.out),
                    shifted_expected,
                    "{label}: shifted plane vk={shift_vk:#x} scan={shift_scan:#x} ext={down_ext}"
                );
                runtime.out.clear();
                assert!(runtime.route_key(u16::from(b'2'), 0x03, false, true, false, false));

                assert!(
                    !runtime.route_key(shift_vk, shift_scan, up_ext, true, false, false),
                    "{label}: shift up vk={shift_vk:#x} scan={shift_scan:#x} ext={up_ext}"
                );
                assert!(!runtime.pressed.contains(&shift));
                assert!(runtime.out.is_empty());

                assert!(runtime.route_key(u16::from(b'2'), 0x03, false, false, false, false));
                assert_eq!(
                    output_keys(&runtime.out),
                    base_expected,
                    "{label}: base plane after up vk={shift_vk:#x} scan={shift_scan:#x}"
                );
                runtime.out.clear();
                assert!(runtime.route_key(u16::from(b'2'), 0x03, false, true, false, false));
            }
        }
    }

    #[test]
    fn extended_right_shift_works_for_passthrough_restore_and_function_keys() {
        let focus = Focus {
            foreground: 10,
            control: 11,
            hkl: 0xe001_0411,
        };
        let mut sample = ForegroundSample {
            focus,
            mode: mode_from_conversion(IME_CMODE_NATIVE | IME_CMODE_ROMAN),
            allowed: true,
            method: LiveIme::Auto,
        };

        // Shingeta kana & romaji: Right Shift with LLKHF_EXTENDED passes shifted letters through
        // and restores pinky shift state across IME off -> on transitions.
        for profile in ["shingeta", "shingeta-kana"] {
            let mut state = test_runtime(
                Settings::parse(&format!(
                    "active-layout=test\n[layout.test]\nprofile={profile}\noverride.timing.mode=fixed\noverride.timing.max_skew_ms=45\noverride.timing.min_overlap_ms=12\n"
                ))
                .unwrap(),
            );
            state.apply_context(focus, sample, false);
            assert!(!state.route_key(VK_RSHIFT, 0x36, true, false, false, false));
            assert!(!state.route_key(b'A'.into(), 0x1e, false, false, false, false));
            assert!(!state.route_key(b'A'.into(), 0x1e, false, true, false, false));
            assert!(
                state.out.is_empty(),
                "{profile}: shifted A should pass through"
            );

            // IME becomes off while Right Shift is held, then active again.
            sample.mode = Mode::Off;
            state.apply_context(focus, sample, false);
            sample.mode = mode_from_conversion(IME_CMODE_NATIVE | IME_CMODE_ROMAN);
            state.apply_context(focus, sample, false);
            assert!(!state.route_key(b'A'.into(), 0x1e, false, false, false, false));
            assert!(!state.route_key(b'A'.into(), 0x1e, false, true, false, false));
            assert!(
                state.out.is_empty(),
                "{profile}: restored Right Shift A should pass through"
            );
            assert!(!state.route_key(VK_RSHIFT, 0x36, true, true, false, false));
            assert!(state.pressed.is_empty());
        }

        // Function-key assignment using Right Shift (e.g. IME On) also matches extended=true.
        let mut ime_runtime = layout_runtime("[機能キー]\n右Shift,日\n[かなシフト無し]\nあ\n");
        ime_runtime.apply_context(focus, sample, false);
        assert!(ime_runtime.route_key(VK_RSHIFT, 0x36, true, false, false, false));
        assert_eq!(output_keys(&ime_runtime.out), vec![KeySpec::ImeOn]);
        ime_runtime.out.clear();
        assert!(ime_runtime.route_key(VK_RSHIFT, 0x36, true, true, false, false));
        assert!(ime_runtime.pressed.is_empty());
    }

    #[test]
    fn other_extended_keys_keep_distinct_extended_identities() {
        let focus = Focus {
            foreground: 10,
            control: 11,
            hkl: JAPANESE as usize,
        };
        let sample = ForegroundSample {
            focus,
            mode: Mode::Japanese {
                roman_flag: Some(true),
            },
            allowed: true,
            method: LiveIme::Always,
        };
        for (vk, scan) in [
            (VK_RCONTROL, 0x1d),
            (VK_RMENU, 0x38),
            (VK_RETURN, 0x1c),
            (VK_LEFT, 0x4b),
            (VK_RIGHT, 0x4d),
            (VK_UP, 0x48),
            (VK_DOWN, 0x50),
            (VK_HOME, 0x47),
        ] {
            let mut runtime =
                layout_runtime("[ローマ字シフト無し]\na,b\n[ローマ字小指シフト]\nc,d\n");
            runtime.apply_context(focus, sample, false);
            let extended = physical_key(scan, true);
            let plain = physical_key(scan, false);

            assert!(
                !runtime.route_key(vk, scan, true, false, true, false),
                "down vk={vk:#x}"
            );
            assert!(runtime.pressed.contains(&extended), "vk={vk:#x}");
            assert!(!runtime.pressed.contains(&plain), "vk={vk:#x}");
            assert!(
                !runtime.route_key(vk, scan, true, true, true, false),
                "up vk={vk:#x}"
            );
            assert!(!runtime.pressed.contains(&extended), "vk={vk:#x}");
        }
        for scan in [0x2a, 0x36] {
            assert!(!physical_extended(scan, true), "shift scan={scan:#x}");
            assert!(!physical_extended(scan, false), "shift scan={scan:#x}");
        }
        for scan in [0x1c, 0x1d, 0x38, 0x47, 0x48, 0x4b, 0x4d, 0x50] {
            assert!(physical_extended(scan, true), "extended scan={scan:#x}");
            assert!(!physical_extended(scan, false), "plain scan={scan:#x}");
        }

        let hkl = unsafe { GetKeyboardLayout(0) } as usize;
        assert_eq!(
            resolve_hook_key(u32::from(VK_RSHIFT), 0x36, LLKHF_EXTENDED, || hkl),
            Some((0x36, false, physical_key(0x36, false)))
        );
        assert_eq!(
            resolve_hook_key(u32::from(VK_RSHIFT), 0, LLKHF_EXTENDED, || hkl),
            Some((0x36, false, physical_key(0x36, false)))
        );
        assert_eq!(
            resolve_hook_key(u32::from(VK_LSHIFT), 0x2a, LLKHF_EXTENDED, || hkl),
            Some((0x2a, false, physical_key(0x2a, false)))
        );
        assert_eq!(
            resolve_hook_key(u32::from(VK_RCONTROL), 0x1d, LLKHF_EXTENDED, || hkl),
            Some((0x1d, true, physical_key(0x1d, true)))
        );
        assert_eq!(
            resolve_hook_key(u32::from(VK_RCONTROL), 0, 0, || hkl),
            Some((0x1d, true, physical_key(0x1d, true)))
        );
    }

    #[test]
    fn editing_keys_pass_through_or_follow_pending_letters_without_queued_repeats() {
        let focus = Focus {
            foreground: 1,
            control: 2,
            hkl: 3,
        };
        for (vk, scan, extended) in [
            (VK_RETURN, 0x1c, false),
            (VK_RETURN, 0x1c, true),
            (VK_BACK, 0x0e, false),
            (VK_DELETE, 0x53, true),
            (VK_LEFT, 0x4b, true),
            (VK_RIGHT, 0x4d, true),
            (VK_UP, 0x48, true),
            (VK_DOWN, 0x50, true),
        ] {
            let mut state = test_runtime(Settings::parse("ime=always").unwrap());
            state.apply_context(focus, ForegroundSample::default(), false);
            let edit =
                |state: &mut Runtime, up| state.route_key(vk, scan, extended, up, false, false);
            assert!(!edit(&mut state, false));
            for _ in 0..32 {
                assert!(!edit(&mut state, false));
            }
            assert!(!edit(&mut state, true));
            assert!(state.out.is_empty());

            for release_before_send in [true, false] {
                // Hold A so the edit key must flush and follow its output.
                assert!(state.route_key(u16::from(b'A'), 0x1e, false, false, false, false));
                assert!(state.out.is_empty());
                assert!(edit(&mut state, false));
                for _ in 0..32 {
                    assert!(edit(&mut state, false));
                }
                assert!(state.route_key(u16::from(b'A'), 0x1e, false, true, false, false));
                if release_before_send {
                    assert!(edit(&mut state, true));
                }
                let output = mem::take(&mut state.out);
                assert!(matches!(
                    output.as_slice(),
                    [Output::Sequence(_), Output::Tap { vk: queued, .. }] if *queued == vk
                ));
                if !release_before_send {
                    state.batches_in_flight = 1;
                    assert!(edit(&mut state, false));
                    assert!(state.out.is_empty());
                    state.batches_in_flight = 0;
                    for _ in 0..32 {
                        assert!(!edit(&mut state, false));
                    }
                    assert!(!edit(&mut state, true));
                }
                assert!(state.out.is_empty());
                assert!(state.deferred.is_empty());
                assert!(state.native_editing.is_empty());
            }
        }
    }

    #[test]
    fn settings_compile_each_bundled_profile_before_hook_installation() {
        for (name, has_space_plane) in [
            ("shingeta", false),
            ("shingeta-kana", false),
            ("naginata-horizontal", true),
            ("naginata-vertical", true),
        ] {
            let settings = Settings::parse(&format!("profile={name}\nime=always")).unwrap();

            assert_eq!(
                !settings
                    .selection
                    .read(None)
                    .unwrap()
                    .compile()
                    .unwrap()
                    .thumbs
                    .is_empty(),
                has_space_plane
            );
        }
        assert!(Settings::parse("profile=missing").is_err());
    }

    #[test]
    fn pausing_cancels_pending_presses_and_drains_their_releases() {
        let focus = Focus {
            foreground: 1,
            control: 2,
            hkl: 3,
        };
        let sample = ForegroundSample {
            focus,
            mode: Mode::Off,
            allowed: true,
            method: LiveIme::Auto,
        };
        let mut state = test_runtime(Settings::parse("ime=always").unwrap());
        let key = physical_key(0x1e, false);
        state.apply_context(focus, sample, false);
        assert!(state.step(Input::Down(key)));
        assert!(state.out.is_empty());

        state.set_enabled(false);
        state.apply_context(focus, sample, false);
        assert!(state.step(Input::Up(key)));
        assert!(state.out.is_empty());
        assert!(!state.step(Input::Down(key)));
        assert!(!state.step(Input::Up(key)));

        state.set_enabled(true);
        state.apply_context(focus, sample, false);
        assert!(state.step(Input::Down(key)));
        assert!(state.step(Input::Up(key)));
        assert_eq!(state.out.len(), 1);
        state.set_enabled(false);
        assert!(state.out.is_empty());
    }

    #[test]
    fn exclusion_cancels_pending_press_and_preserves_its_release_route() {
        let focus = Focus {
            foreground: 1,
            control: 2,
            hkl: 3,
        };
        let unknown = Focus {
            foreground: 4,
            control: 5,
            hkl: 6,
        };
        let settings = Settings::parse("ime=always\nexclude-title=private").unwrap();
        let mut state = test_runtime(settings);
        let mut sample = ForegroundSample {
            focus,
            mode: Mode::Off,
            allowed: true,
            method: LiveIme::Auto,
        };
        state.apply_context(unknown, sample, false);
        assert!(!state.context.enabled);

        state.apply_context(focus, sample, false);
        let key = physical_key(0x1e, false);
        assert!(state.step(Input::Down(key)));
        assert!(state.out.is_empty());

        sample.allowed = false;
        state.apply_context(focus, sample, false);
        assert!(!state.context.enabled);
        assert!(state.step(Input::Up(key)));
        assert!(state.out.is_empty());
        assert!(!state.step(Input::Down(key)));
        assert!(!state.step(Input::Up(key)));

        sample.allowed = true;
        state.apply_context(focus, sample, false);
        assert!(state.step(Input::Down(key)));
        state.step(Input::Boundary);
        assert_eq!(state.out.len(), 1);
        state.apply_context(unknown, sample, false);
        assert!(state.out.is_empty(), "previous target's queued output");
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_delivers_naginata_chord_enter_and_space_plane() {
        check_native_edit(
            "profile=naginata-horizontal\nime=always",
            "teli\r\nse ",
            &[
                (40, &[(0x32, false), (0x12, false), (0x25, false)]), // M E K
                (
                    40,
                    &[
                        (0x32, true),
                        (0x12, true),
                        (0x25, true),
                        (0x1c, false),
                        (0x1c, true),
                    ],
                ),
                (80, &[(0x39, false)]),
                (40, &[(0x1e, false), (0x1e, true), (0x39, true)]),
                (0, &[(0x39, false), (0x39, true)]),
            ],
        );
    }

    #[test]
    fn config_reads_layout_help_position_and_duration() {
        let defaults = Settings::parse("").unwrap();
        assert_eq!(defaults.help_position, crate::layout_help::Position::Above);
        assert_eq!(defaults.help_duration, None);
        let settings = Settings::parse(
            "layout-help-enabled=true\nlayout-help-position=left\nlayout-help-duration-ms=3500",
        )
        .unwrap();
        assert_eq!(settings.help_position, crate::layout_help::Position::Left);
        assert_eq!(settings.help_duration, Some(Duration::from_millis(3500)));
        assert!(Settings::parse("layout-help-enabled=true\nlayout-help-position=center").is_err());
        assert!(Settings::parse("layout-help-enabled=true\nlayout-help-duration-ms=0").is_err());
    }

    #[test]
    fn hotkey_conflict_preserves_previous_registrations() {
        let parse = |key: &str| {
            Settings::parse(&format!("shortcut-layout-help=Ctrl+Alt+Shift+{key}"))
                .unwrap()
                .shortcuts
        };
        let mut active = RegisteredHotkeys::default();
        let previous = parse("F7");
        active.update(&previous).unwrap();
        let next = parse("F8");
        let (_, shortcut) = next.bindings().next().unwrap();
        let blocker = RegisteredHotkeys(vec![
            register_hotkey(&active.0, Action::LayoutHelp, shortcut).unwrap(),
        ]);
        assert!(active.update(&next).is_err());
        assert_eq!(active.0[0].shortcut, *previous.bindings().next().unwrap().1);
        drop(blocker);
        active.update(&next).unwrap();
        assert_eq!(active.0[0].shortcut, *shortcut);
        active.update(&Shortcuts::default()).unwrap();
        assert!(active.0.is_empty());
    }

    #[test]
    fn layout_help_switch_updates_the_registered_hotkey_without_restart() {
        let base = "shortcut-layout-help=Ctrl+Alt+Shift+F5";
        let disabled = format!("{base}\nlayout-help-enabled=false\n");
        let enabled = format!("{base}\nlayout-help-enabled=true\n");
        let file = TempInput::new("ini", disabled.trim_end());
        let (selection, options) = parse_live(&disabled).unwrap();
        let (initial, _, _) =
            crate::profile::LiveSnapshot::initial(&selection, Some(&file.0), options);
        let (sender, receiver) = std::sync::mpsc::channel();
        let updates = Updates::watch(file.0.clone(), initial, parse_live, move || {
            let _ = sender.send(());
        });
        updates.request_reload();
        receiver.recv_timeout(Duration::from_secs(4)).unwrap();
        updates.latest().unwrap().unwrap();
        let mut registered = RegisteredHotkeys::default();
        for (original, updated, expected) in [
            (&disabled, &enabled, true),
            (&enabled, &disabled, false),
            (&disabled, &enabled, true),
        ] {
            crate::profile::save_selection(&file.0, original, updated).unwrap();
            receiver.recv_timeout(Duration::from_secs(4)).unwrap();
            let update = updates.latest().unwrap().unwrap();
            assert_eq!(update.options.help_enabled, expected);
            registered.update(&update.options.shortcuts).unwrap();
            assert_eq!(!registered.0.is_empty(), expected);
        }
    }

    #[test]
    fn config_registers_layout_help_shortcut() {
        use crate::shortcuts::Action;
        let settings = Settings::parse("shortcut-layout-help=Ctrl+Alt+F10").unwrap();
        assert!(settings.help_enabled);
        let disabled = Settings::parse(
            "layout-help-enabled=false\nshortcut-layout-help=Ctrl+Alt+F10\nshortcut-next=Ctrl+Alt+F10",
        ).unwrap();
        assert!(!disabled.help_enabled);
        assert!(
            disabled
                .shortcuts
                .bindings()
                .all(|(action, _)| action != Action::LayoutHelp)
        );
        assert!(
            settings
                .shortcuts
                .bindings()
                .any(|(action, _)| action == Action::LayoutHelp)
        );
        assert!(
            Settings::parse("shortcut-layout-help=Ctrl+Alt+F10\nshortcut-next=Ctrl+Alt+F10")
                .is_err()
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_keeps_symbol_lookups_out_of_the_editor() {
        check_native_edit(
            "profile=shingeta\nime=always\nshortcut-layout-help=Ctrl+Shift+F10",
            "-",
            &[
                (50, &[(0x1d, false), (0x2a, false), (0x44, false)]),
                (50, &[(0x44, true), (0x2a, true), (0x1d, true)]),
                (50, &[(0x0c, false), (0x0c, true)]),
                (50, &[(0x1d, false), (0x2a, false), (0x44, false)]),
                (50, &[(0x44, true), (0x2a, true), (0x1d, true)]),
                (50, &[(0x33, false), (0x33, true)]),
                (50, &[(0x1d, false), (0x2a, false), (0x44, false)]),
                (50, &[(0x44, true), (0x2a, true), (0x1d, true)]),
                (50, &[(0x34, false), (0x34, true)]),
                (30, &[(0x10, false), (0x10, true)]),
            ],
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_searches_layout_then_delivers_the_chord() {
        check_native_edit_with_popup(
            "profile=shingeta\nime=always\nshortcut-layout-help=Ctrl+Shift+KeyH",
            "do",
            &[
                (50, &[(0x1d, false), (0x2a, false), (0x23, false)]),
                (50, &[(0x23, true), (0x2a, true), (0x1d, true)]),
                (20, &[(0x20, false), (0x20, true)]),
                (30, &[(0x18, false), (0x18, true)]),
                (30, &[(0x1f, false), (0x17, false)]),
                (30, &[(0x1f, true), (0x17, true)]),
            ],
            None,
            Some("ど → S + I"),
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_delivers_shingeta_before_enter() {
        check_native_edit(
            "profile=shingeta\nime=always",
            "rilyo\r\n",
            &[
                (10, &[(0x1e, false), (0x18, false)]), // A O
                (
                    0,
                    &[(0x1e, true), (0x18, true), (0x1c, false), (0x1c, true)],
                ),
            ],
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_delivers_shingetsu_prefix_and_ordered_backspace() {
        // The helper disables IME. In raw input, Backspace removes the last
        // romaji letter, making the placement of both Backspaces observable.
        check_native_edit(
            "profile=shingetsu\nime=always",
            "pilyohbpa\r\n",
            &[
                (
                    10,
                    &[
                        (0x25, false),
                        (0x26, false),
                        (0x10, false),
                        (0x10, true),
                        (0x26, true),
                        (0x25, true),
                    ],
                ),
                (20, &[(0x1e, false), (0x1e, true)]),
                (
                    20,
                    &[
                        (0x26, false),
                        (0x26, true),
                        (0x26, false),
                        (0x26, true),
                        (0x1c, false),
                        (0x1c, true),
                    ],
                ),
            ],
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_repeats_backspace_after_shingeta_output() {
        check_native_edit(
            "profile=shingeta\nime=always",
            "ri",
            &[
                (10, &[(0x1e, false), (0x18, false)]), // A O
                (900, &[(0x1e, true), (0x18, true), (0x0e, false)]),
                (200, &[(0x0e, false)]),
                (200, &[(0x0e, false)]),
                (700, &[(0x0e, true)]),
            ],
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_delivers_shingeta_pinky_shift() {
        check_native_edit(
            "profile=shingeta\nime=always",
            "AAno",
            &[
                (60, &[(0x2a, false)]),
                (60, &[(0x1e, false), (0x1e, true)]),
                (60, &[(0x2a, true), (0x36, false)]),
                (60, &[(0x1e, false), (0x1e, true)]),
                (60, &[(0x36, true)]),
                (60, &[(0x1e, false), (0x1e, true)]),
            ],
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_leaves_an_excluded_window_untouched() {
        check_native_edit(
            "profile=shingeta\nime=always\nexclude-title=native smoke test",
            "ao",
            &[
                (10, &[(0x1e, false), (0x18, false)]),
                (0, &[(0x1e, true), (0x18, true)]),
            ],
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_applies_scoped_exclusion_only_to_the_matching_app() {
        let executable = std::env::current_exe().unwrap();
        for (app, expected) in [
            (executable.to_str().unwrap(), "ao"),
            ("unrelated.exe", "rilyo"),
        ] {
            let rule = serde_json::json!({"app":app,"title":"native smoke test"});
            check_native_edit(
                &format!("profile=shingeta\nime=always\nexclude-target={rule}"),
                expected,
                &[
                    (10, &[(0x1e, false), (0x18, false)]),
                    (0, &[(0x1e, true), (0x18, true)]),
                ],
            );
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_applies_external_kky_prefix_once() {
        check_native_layout(
            "[ローマ字シフト無し]\na,c\n[ローマ字左親指シフト]\nb\n[桔梗設定]\nthumb.left.key=space\nthumb.left.mode=prefix",
            "cba",
            &[
                (35, &[(0x39, false), (0x39, true)]),
                (35, &[(0x03, false), (0x03, true)]),
                (35, &[(0x02, false), (0x02, true)]),
                (0, &[(0x02, false), (0x02, true)]),
            ],
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_recognizes_external_kky_timed_thumb_and_late_tap() {
        check_native_layout(
            "[ローマ字シフト無し]\na\n[ローマ字左親指シフト]\nb\n[桔梗設定]\ntiming.mode=fixed\ntiming.max_skew_ms=25\ntiming.min_overlap_ms=5\nthumb.left.key=space\nthumb.left.mode=chord\nthumb.left.tap=native",
            "bba ",
            &[
                (40, &[(0x39, false), (0x02, false)]),
                (35, &[(0x02, true), (0x39, true)]),
                (40, &[(0x02, false), (0x39, false)]),
                (35, &[(0x02, true), (0x39, true)]),
                (80, &[(0x39, false)]),
                (25, &[(0x02, false), (0x02, true)]),
                (0, &[(0x39, true)]),
            ],
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_reuses_a_continuous_thumb_after_a_letter_first_chord() {
        check_native_layout(
            "[ローマ字シフト無し]\na\n[ローマ字左親指シフト]\nb\n[桔梗設定]\ntiming.mode=overlap\ntiming.overlap_min_percent=50\nthumb.left.key=space\nthumb.left.mode=continuous\nthumb.left.tap=native",
            "bba",
            &[
                (40, &[(0x02, false), (0x39, false)]),
                (90, &[(0x02, true)]),
                (30, &[(0x02, false)]),
                (30, &[(0x02, true), (0x39, true)]),
                (30, &[(0x02, false), (0x02, true)]),
            ],
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_uses_left_alt_as_an_extended_thumb() {
        check_native_layout(
            "[機能キー]\n左Alt,拡張1\n[ローマ字シフト無し]\na\n[拡張親指シフト1]\nb\n[桔梗設定]\nthumb.ext1.key=extended1\nthumb.ext1.mode=held\nthumb.ext1.tap=space",
            "ba ",
            &[
                (40, &[(0x38, false)]),
                (35, &[(0x02, false), (0x02, true), (0x38, true)]),
                (35, &[(0x02, false), (0x02, true)]),
                (0, &[(0x38, false), (0x38, true)]),
            ],
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_repeats_the_timed_thumb_without_an_extra_tap() {
        check_native_layout(
            "[ローマ字シフト無し]\na\n[ローマ字左親指シフト]\nb\n[桔梗設定]\nthumb.left.key=space\nthumb.left.mode=chord\nthumb.left.tap=space\nthumb.left.repeat=true\ncharacter.repeat_assigned=false",
            "  a",
            &[
                (60, &[(0x39, false)]),
                (40, &[(0x39, false)]),
                (40, &[(0x39, false)]),
                (30, &[(0x39, true)]),
                (35, &[(0x02, false)]),
                (35, &[(0x02, true)]),
            ],
        );
    }

    fn check_native_layout(contents: &str, expected: &'static str, groups: &'static [TimedKeys]) {
        let layout = TempInput::new("kky", contents);
        check_native_edit(
            &format!("ime=always\nlayout={}", layout.0.display()),
            expected,
            groups,
        );
    }

    struct TempInput(PathBuf);

    impl Drop for TempInput {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    impl TempInput {
        fn new(extension: &str, contents: &str) -> Self {
            use std::io::Write;
            let unique = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "kikyo2-native-{}-{unique}.{extension}",
                std::process::id()
            ));
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            let file_path = Self(path);
            writeln!(file, "{contents}").unwrap();
            drop(file);
            file_path
        }
    }

    type TimedKeys = (u64, &'static [(u16, bool)]);

    fn check_native_edit(settings: &str, expected: &'static str, groups: &'static [TimedKeys]) {
        check_native_edit_with_reload(settings, expected, groups, None);
    }

    struct Reload {
        path: PathBuf,
        before_group: usize,
        text: String,
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_passes_keys_through_after_removing_last_layout() {
        let initial = "ime=always\nprofile=shingeta\n";
        let settings = TempInput::new("ini", initial);
        check_native_edit_with_reload(
            initial,
            "noa",
            &[
                (45, &[(0x1e, false)]),
                (60, &[(0x1e, true)]),
                (45, &[(0x1e, false)]),
                (60, &[(0x1e, true)]),
            ],
            Some(Reload {
                path: settings.0.clone(),
                before_group: 2,
                text: "ime=always\n".to_owned(),
            }),
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_reuses_f_during_shingeta_continuous_shift() {
        check_native_edit_with_reload(
            "ime=always\nactive-layout=test\n[layout.test]\nprofile=shingeta\noverride.character.continuous=true\n",
            "mori",
            &[
                (40, &[(0x21, false), (0x25, false)]),
                (40, &[(0x25, true)]),
                (40, &[(0x26, false)]),
                (40, &[(0x26, true), (0x21, true)]),
            ],
            None,
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_switches_registration_tuning_while_running() {
        let config = |id| {
            format!(
                "ime=always\nactive-layout={id}\n[layout.fast]\nprofile=shingeta\n[layout.strict]\nprofile=shingeta\noverride.timing.mode=overlap\noverride.timing.overlap_min_percent=100\n"
            )
        };
        let initial = config("fast");
        let settings = TempInput::new("ini", &initial);
        check_native_edit_with_reload(
            &initial,
            "rilyonoga",
            &[
                (40, &[(0x1e, false), (0x18, false)]),
                (45, &[(0x1e, true)]),
                (80, &[(0x18, true)]),
                (40, &[(0x1e, false), (0x18, false)]),
                (45, &[(0x1e, true)]),
                (45, &[(0x18, true)]),
            ],
            Some(Reload {
                path: settings.0.clone(),
                before_group: 3,
                text: config("strict"),
            }),
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and briefly focuses its own EDIT window"]
    fn native_hook_switches_ime_policy_without_layout_change() {
        let initial = "active-layout=shingeta\n[layout.shingeta]\nprofile=shingeta\n";
        let always = format!("ime=always\n{initial}");
        for (before, after, expected) in [
            (initial, always.as_str(), "arilyo"),
            (always.as_str(), initial, "noao"),
        ] {
            let file = TempInput::new("ini", before);
            check_native_edit_with_reload(
                before,
                expected,
                &[
                    (45, &[(0x1e, false)]),
                    (60, &[(0x1e, true)]),
                    (40, &[(0x1e, false), (0x18, false)]),
                    (45, &[(0x1e, true)]),
                    (80, &[(0x18, true)]),
                ],
                Some(Reload {
                    path: file.0.clone(),
                    before_group: 2,
                    text: after.to_owned(),
                }),
            );
        }
    }

    #[test]
    #[ignore = "requires a foreground Sakura Editor document created for the test"]
    fn native_layout_help_in_sakura_editor() {
        let focus = Focus::current();
        let window = focus.foreground as HWND;
        let mut title = [0u16; 512];
        let len = unsafe { GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32) };
        let title = String::from_utf16_lossy(&title[..len as usize]);
        assert!(title.contains("Kikyo2-Sakura-Probe-") && title.contains("サクラエディタ"));
        TEST_WINDOW.store(focus.foreground, Relaxed);
        let id = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        let original = "profile=shingeta\nshortcut-layout-help=Ctrl+Shift+F10";
        let file = TempInput::new("ini", original);
        let saved_path = file.0.clone();
        let input = thread::spawn(move || {
            thread::sleep(Duration::from_millis(160));
            let drive = |hotkey_scan| {
                for keys in [
                    &[
                        (0x1d, false),
                        (0x2a, false),
                        (hotkey_scan, false),
                        (hotkey_scan, true),
                        (0x2a, true),
                        (0x1d, true),
                    ][..],
                    &[(0x20, false), (0x20, true), (0x18, false), (0x18, true)][..],
                ] {
                    if Focus::current().foreground != focus.foreground {
                        return None;
                    }
                    let events: Vec<_> = keys
                        .iter()
                        .map(|&(scan, up)| {
                            let mut event = raw_input(0, scan, false, up);
                            event.Anonymous.ki.dwExtraInfo = TEST_INPUT;
                            event
                        })
                        .collect();
                    if unsafe {
                        SendInput(
                            events.len() as u32,
                            events.as_ptr(),
                            size_of::<INPUT>() as i32,
                        )
                    } != events.len() as u32
                    {
                        return None;
                    }
                    thread::sleep(Duration::from_millis(140));
                }
                let overlay = unsafe {
                    FindWindowW(
                        crate::layout_help::WINDOW_CLASS,
                        windows_sys::w!("ど → S + I"),
                    )
                };
                let mut owner = 0;
                unsafe { GetWindowThreadProcessId(overlay, &mut owner) };
                let mut rect = RECT::default();
                (!overlay.is_null()
                    && owner == std::process::id()
                    && unsafe { IsWindowVisible(overlay) } != 0
                    && unsafe { GetWindowRect(overlay, &mut rect) } != 0
                    && Focus::current().foreground == focus.foreground)
                    .then_some((overlay, rect))
            };
            let verify = || {
                let (_, above) = drive(0x44).ok_or("default popup not visible")?;
                let updated = format!(
                    "{}\nlayout-help-position=below\nlayout-help-duration-ms=600",
                    original.replace("F10", "F9")
                );
                crate::profile::save_selection(&saved_path, &format!("{original}\n"), &updated)
                    .map_err(|_| "settings could not be saved")?;
                thread::sleep(Duration::from_millis(700));
                let (overlay, below) = drive(0x43).ok_or("popup not visible after saving")?;
                if below.top <= above.bottom {
                    return Err("saved position did not move the popup below the caret");
                }
                thread::sleep(Duration::from_millis(700));
                if unsafe { IsWindowVisible(overlay) } != 0 {
                    return Err("popup did not close after the saved duration");
                }
                if drive(0x44).is_some() {
                    return Err("previous shortcut still opens layout help");
                }
                Ok(())
            };
            let result = verify();
            unsafe { PostThreadMessageW(id, WM_STOP, 0, 0) };
            result
        });
        let result = run_config(Settings::parse(original).unwrap(), Some(file.0.clone()));
        TEST_WINDOW.store(0, Relaxed);
        result.unwrap();
        input.join().unwrap().unwrap();
    }

    #[test]
    #[ignore = "requires a foreground Excel threaded comment box created for the test"]
    fn native_shingeta_in_excel_comment() {
        let focus = Focus::current();
        assert_ne!(focus.foreground, 0, "no foreground window");
        let mut class = [0u16; 256];
        let len = unsafe {
            GetClassNameW(
                focus.control as HWND,
                class.as_mut_ptr(),
                class.len() as i32,
            )
        };
        let control_class = String::from_utf16_lossy(&class[..len as usize]);
        assert_eq!(control_class, "NetUIHWND", "expected Excel NetUIHWND focus");
        assert_eq!(
            probe_ime_imm(focus, LiveIme::Auto),
            ImmProbe::IndeterminateOff,
            "expected IMM indeterminate off on NetUIHWND"
        );

        TEST_WINDOW.store(focus.foreground, Relaxed);
        let id = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        let input = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            let send = |keys: &[(u16, bool)]| -> Result<(), &'static str> {
                if Focus::current().foreground != focus.foreground {
                    return Err("Excel comment lost focus");
                }
                let events: Vec<_> = keys
                    .iter()
                    .map(|&(scan, up)| {
                        let mut event = raw_input(0, scan, false, up);
                        event.Anonymous.ki.dwExtraInfo = TEST_INPUT;
                        event
                    })
                    .collect();
                let sent = unsafe {
                    SendInput(
                        events.len() as u32,
                        events.as_ptr(),
                        mem::size_of::<INPUT>() as i32,
                    )
                };
                if sent == events.len() as u32 {
                    Ok(())
                } else {
                    Err("SendInput failed")
                }
            };
            let drive = || -> Result<(), &'static str> {
                // 1. IME OFF: physical K passes through as 'k'.
                send(&[(0x25, false), (0x25, true)])?;
                thread::sleep(Duration::from_millis(120));
                // 2. Toggle IME ON with Hankaku/Zenkaku (0x29).
                send(&[(0x29, false), (0x29, true)])?;
                thread::sleep(Duration::from_millis(300));
                // 3. IME ON: Shingeta K -> 'i' (い), A+O -> 'rilyo' (りょ), Enter to commit.
                send(&[(0x25, false), (0x25, true)])?;
                thread::sleep(Duration::from_millis(120));
                send(&[(0x1e, false), (0x18, false)])?;
                thread::sleep(Duration::from_millis(35));
                send(&[(0x1e, true), (0x18, true)])?;
                thread::sleep(Duration::from_millis(120));
                send(&[(0x1c, false), (0x1c, true)])?;
                thread::sleep(Duration::from_millis(120));
                // 4. Toggle IME OFF again.
                send(&[(0x29, false), (0x29, true)])?;
                thread::sleep(Duration::from_millis(300));
                // 5. IME OFF: physical K passes through as 'k'.
                send(&[(0x25, false), (0x25, true)])?;
                thread::sleep(Duration::from_millis(120));
                Ok(())
            };
            let result = drive();
            unsafe { PostThreadMessageW(id, WM_STOP, 0, 0) };
            result
        });
        let result = run_config(Settings::parse("profile=shingeta\nime=imm").unwrap(), None);
        TEST_WINDOW.store(0, Relaxed);
        result.unwrap();
        input.join().unwrap().unwrap();
    }

    fn check_native_edit_with_reload(
        settings: &str,
        expected: &'static str,
        groups: &'static [TimedKeys],
        reload: Option<Reload>,
    ) {
        check_native_edit_with_popup(settings, expected, groups, reload, None);
    }

    fn check_native_edit_with_popup(
        settings: &str,
        expected: &'static str,
        groups: &'static [TimedKeys],
        reload: Option<Reload>,
        popup: Option<&'static str>,
    ) {
        let window = unsafe {
            CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("Kikyo2 native smoke test").as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                30,
                30,
                500,
                180,
                ptr::null_mut(),
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        assert!(!window.is_null(), "{}", io::Error::last_os_error());
        let edit = unsafe {
            CreateWindowExW(
                0,
                wide("EDIT").as_ptr(),
                wide("").as_ptr(),
                WS_CHILD | WS_VISIBLE | ES_MULTILINE as u32 | ES_WANTRETURN as u32,
                0,
                0,
                400,
                120,
                window,
                ptr::null_mut(),
                GetModuleHandleW(ptr::null()),
                ptr::null(),
            )
        };
        assert!(!edit.is_null());
        unsafe {
            ImmAssociateContext(edit, ptr::null_mut());
            SetForegroundWindow(window);
            SetActiveWindow(window);
            SetFocus(edit);
        }
        if Focus::current().foreground != window as usize {
            unsafe {
                DestroyWindow(window);
            }
            panic!("Windows did not activate the test EDIT window");
        }
        TEST_WINDOW.store(window as usize, Relaxed);
        let id = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        let window_id = window as usize;
        let edit_id = edit as usize;
        let config_path = reload.as_ref().map(|change| change.path.clone());
        let input = thread::spawn(move || {
            thread::sleep(Duration::from_millis(150));
            let drive = || -> io::Result<()> {
                let send = |keys: &[(u16, bool)]| -> io::Result<()> {
                    if Focus::current().foreground != window_id {
                        return Err(io::Error::other("test window lost focus"));
                    }
                    let events: Vec<_> = keys
                        .iter()
                        .map(|&(scan, up)| {
                            let mut input = raw_input(0, scan, false, up);
                            input.Anonymous.ki.dwExtraInfo = TEST_INPUT;
                            input
                        })
                        .collect();
                    let sent = unsafe {
                        SendInput(
                            events.len() as u32,
                            events.as_ptr(),
                            mem::size_of::<INPUT>() as i32,
                        )
                    };
                    if sent == events.len() as u32 {
                        Ok(())
                    } else {
                        Err(io::Error::last_os_error())
                    }
                };
                for (group, &(delay, keys)) in groups.iter().enumerate() {
                    if let Some(change) = &reload
                        && change.before_group == group
                    {
                        std::fs::write(&change.path, &change.text)?;
                        thread::sleep(Duration::from_millis(900));
                    }
                    send(keys)?;
                    thread::sleep(Duration::from_millis(delay));
                }
                if let Some(caption) = popup {
                    let caption = wide(caption);
                    let overlay =
                        unsafe { FindWindowW(crate::layout_help::WINDOW_CLASS, caption.as_ptr()) };
                    if overlay.is_null() || unsafe { IsWindowVisible(overlay) } == 0 {
                        return Err(io::Error::other("layout help result popup was not visible"));
                    }
                }
                for _ in 0..30 {
                    let mut len = 0;
                    let read = unsafe {
                        SendMessageTimeoutW(
                            edit_id as HWND,
                            WM_GETTEXTLENGTH,
                            0,
                            0,
                            SMTO_ABORTIFHUNG | SMTO_BLOCK,
                            20,
                            &mut len,
                        )
                    };
                    if read != 0 && len >= expected.len() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(15));
                }
                Ok(())
            };
            let result = drive();
            unsafe {
                PostThreadMessageW(id, WM_STOP, 0, 0);
            }
            result
        });
        let run = run_config(Settings::parse(settings).unwrap(), config_path);
        let result = input.join().unwrap();
        let mut buffer = [0u16; 64];
        let len = unsafe { GetWindowTextW(edit, buffer.as_mut_ptr(), buffer.len() as i32) };
        unsafe {
            DestroyWindow(window);
        }
        TEST_WINDOW.store(0, Relaxed);
        run.unwrap();
        result.unwrap();
        assert_eq!(String::from_utf16_lossy(&buffer[..len as usize]), expected);
    }
}
