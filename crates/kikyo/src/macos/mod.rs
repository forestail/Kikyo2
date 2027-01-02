use crate::profile::LiveIme;
mod ffi;
mod help_popup;
mod keys;

pub(crate) fn shortcut_key(scan: u16, extended: bool) -> Option<u16> {
    keys::native(scan, extended)
}

pub(crate) fn supports_virtual_thumb(key: kikyo_core::Key) -> bool {
    let kikyo_core::Key(raw) = key;
    keys::native(raw & 0x7fff, raw & 0x8000 != 0).is_some()
}

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use kikyo_core::legacy::{KeySpec, KeyStroke, Modifiers};
use kikyo_core::{Context, Input, Key, Time};
use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace};

use crate::layout_help::{Help, Options as HelpOptions, SearchKey};
use crate::profile::{LiveOptions, Planes, Selection, Updates};
use crate::typing::Typing;
use ffi::*;

const ANNOTATED_SESSION: u32 = 2;
const LEFT_MOUSE_DOWN: u32 = 1;
const RIGHT_MOUSE_DOWN: u32 = 3;
const POINTER_EDITS: u64 = (1 << LEFT_MOUSE_DOWN)
    | (1 << 2)
    | (1 << RIGHT_MOUSE_DOWN)
    | (1 << 4)
    | (1 << 6)
    | (1 << 7)
    | (1 << 25)
    | (1 << 26)
    | (1 << 27);
const KEY_DOWN: u32 = 10;
const KEY_UP: u32 = 11;
const FLAGS_CHANGED: u32 = 12;
const TAP_TIMEOUT: u32 = 0xffff_fffe;
const TAP_DISABLED: u32 = 0xffff_ffff;
const FIELD_REPEAT: u32 = 8;
const FIELD_KEY: u32 = 9;
const FIELD_TARGET_PID: u32 = 40;
const FIELD_MARKER: u32 = 42;
const MARKER: i64 = 0x4b49_4b32;
const SHIFT: u64 = 1 << 17;
const CTRL: u64 = 1 << 18;
const ALT: u64 = 1 << 19;
const COMMAND: u64 = 1 << 20;
const SHORTCUT: u64 = CTRL | ALT | COMMAND;
const SPACE: u16 = 0x31;
const PROBE_INTERVAL: Duration = Duration::from_millis(15);
const FOCUS_GRACE: Duration = Duration::from_millis(60);
const MAX_SAMPLE_AGE: Duration = Duration::from_millis(120);
const AX_TIMEOUT_SECS: f32 = 0.05;

struct Settings {
    selection: Selection,
    always: bool,
    enabled: bool,
    shortcuts: crate::shortcuts::Shortcuts,
    help: HelpOptions,
    bundles: Vec<String>,
    titles: Vec<String>,
    targets: Vec<crate::target_exclusion::TargetExclusion>,
}

impl Settings {
    fn parse(text: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let (selection, fields) = Selection::settings(text)?;
        let help = HelpOptions::read(&fields)?;
        let mut settings = Self {
            selection,
            help,
            always: false,
            enabled: true,
            shortcuts: crate::shortcuts::Shortcuts::default(),
            bundles: Vec::new(),
            titles: Vec::new(),
            targets: Vec::new(),
        };
        for (key, value, at) in fields {
            if settings.help.skip_field(key) {
                continue;
            }
            if settings
                .shortcuts
                .parse(key, value)
                .map_err(|error| format!("{}:{}: {error}", at.line, at.column))?
            {
                continue;
            }
            let invalid = || format!("{}:{}: unknown setting or value", at.line, at.column);
            match (key, value) {
                ("ime", "source") => settings.always = false,
                ("ime", "always") => settings.always = true,
                ("enabled", "true") => settings.enabled = true,
                ("enabled", "false") => settings.enabled = false,
                ("exclude-bundle", value) if !value.is_empty() => {
                    settings.bundles.push(value.to_lowercase())
                }
                ("exclude-title", value) if !value.is_empty() => {
                    settings.titles.push(value.to_lowercase())
                }
                ("exclude-target", value) => settings.targets.push(
                    crate::target_exclusion::TargetExclusion::parse(value)
                        .map_err(|error| format!("{}:{}: {error}", at.line, at.column))?,
                ),
                _ => return Err(invalid().into()),
            }
        }
        settings.shortcuts.validate()?;
        Ok(settings)
    }
    fn live_options(&self) -> LiveOptions {
        LiveOptions {
            ime: if self.always {
                LiveIme::Always
            } else {
                LiveIme::Auto
            },
            help_enabled: self.help.enabled,
            help_position: self.help.position,
            help_duration: self.help.duration,
            shortcuts: self.shortcuts.clone(),
        }
    }
}

#[derive(Clone, PartialEq)]
struct Sample {
    pid: i32,
    non_activating: bool,
    frontmost_pid: Option<i32>,
    bundle: Option<String>,
    focus: u64,
    title: Option<String>,
    started: Instant,
    time: Instant,
}

#[derive(Clone, Default)]
struct FocusSample {
    last: Option<Sample>,
    failure: Option<FocusFailure>,
}

#[derive(Clone, Copy)]
struct FocusFailure {
    since: Instant,
    reason: &'static str,
}

impl FocusFailure {
    fn deadline(self) -> Instant {
        self.since + FOCUS_GRACE
    }
}

type SharedSample = Arc<RwLock<FocusSample>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Confirmed((i32, u64)),
    Unverified {
        focus: (i32, u64),
        until: Instant,
        reason: &'static str,
    },
    Unavailable(&'static str),
}

fn ax_pid(element: &Owned) -> Option<i32> {
    let mut pid = 0;
    (unsafe { AXUIElementGetPid(element.as_ptr(), &mut pid) } == 0 && pid > 0).then_some(pid)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppPolicy {
    Regular,
    Accessory,
    Prohibited,
}

fn app_policy_and_bundle(pid: i32, bundle_needed: bool) -> (Option<AppPolicy>, Option<String>) {
    autoreleasepool(|_| {
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
            return (None, None);
        };
        let policy = match app.activationPolicy() {
            NSApplicationActivationPolicy::Regular => AppPolicy::Regular,
            NSApplicationActivationPolicy::Accessory => AppPolicy::Accessory,
            NSApplicationActivationPolicy::Prohibited => AppPolicy::Prohibited,
            _ => AppPolicy::Accessory,
        };
        let bundle = if bundle_needed {
            app.bundleIdentifier().map(|id| id.to_string())
        } else {
            None
        };
        (Some(policy), bundle)
    })
}

fn app_info(pid: i32, bundle_needed: bool) -> (bool, Option<String>) {
    let (policy, bundle) = app_policy_and_bundle(pid, bundle_needed);
    let non_activating = matches!(policy, Some(AppPolicy::Accessory | AppPolicy::Prohibited));
    (non_activating, bundle)
}

fn hosted_remote_target_allowed(
    settings: &Settings,
    focus_policy: Option<AppPolicy>,
    target_policy: Option<AppPolicy>,
    target_bundle: Option<&str>,
) -> bool {
    // Sandboxed apps host out-of-process remote views (such as Save/Open panels in
    // com.apple.appkit.xpc.openAndSavePanelService) that run with Prohibited activation
    // policy while Accessibility reports the focused element under the host Regular app.
    if focus_policy != Some(AppPolicy::Regular) || target_policy != Some(AppPolicy::Prohibited) {
        return false;
    }
    if settings.bundles.is_empty() && settings.targets.is_empty() {
        return true;
    }
    let Some(bundle) = target_bundle else {
        return false;
    };
    if settings.bundles.contains(&bundle.to_lowercase()) {
        return false;
    }
    !settings.targets.iter().any(|rule| rule.app == bundle)
}

fn same_ax_element(left: &Option<Owned>, right: &Option<Owned>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left.same(right),
        (None, None) => true,
        _ => false,
    }
}

fn monitor_focus(
    published: SharedSample,
    stop: Arc<AtomicBool>,
    title_needed: bool,
    bundle_needed: bool,
) {
    let Some(system) = (unsafe { Owned::new(AXUIElementCreateSystemWide()) }) else {
        return;
    };
    let (
        Some(focused_app),
        Some(focused),
        Some(window_name),
        Some(main_window_name),
        Some(element_window),
        Some(title_name),
    ) = (
        cf_string(c"AXFocusedApplication"),
        cf_string(c"AXFocusedUIElement"),
        cf_string(c"AXFocusedWindow"),
        cf_string(c"AXMainWindow"),
        cf_string(c"AXWindow"),
        cf_string(c"AXTitle"),
    )
    else {
        return;
    };
    unsafe {
        AXUIElementSetMessagingTimeout(system.as_ptr(), AX_TIMEOUT_SECS);
    }
    let mut previous: Option<(i32, Option<Owned>, Option<Owned>)> = None;
    let mut revision = 0;
    let mut published_sample = FocusSample::default();
    while !stop.load(Relaxed) {
        let started = Instant::now();
        let mut lookup = || {
            let (pid, app, control, non_activating, bundle) =
                if let Some(control) = attribute(&system, &focused) {
                    let pid = ax_pid(&control).ok_or("ax_focused_control_pid_unavailable")?;
                    let app = unsafe { Owned::new(AXUIElementCreateApplication(pid)) }
                        .ok_or("ax_application_element_unavailable")?;
                    unsafe {
                        AXUIElementSetMessagingTimeout(app.as_ptr(), AX_TIMEOUT_SECS);
                        AXUIElementSetMessagingTimeout(control.as_ptr(), AX_TIMEOUT_SECS);
                    }
                    let (non_activating, bundle) = app_info(pid, bundle_needed);
                    (pid, app, Some(control), non_activating, bundle)
                } else {
                    // System-wide AXFocusedUIElement can transiently time out even for regular apps
                    // (or fail for non-activating panels such as Spotlight). Fall back to
                    // AXFocusedApplication and then the frontmost application directly.
                    let (pid, app, non_activating, bundle) =
                        if let Some(app) = attribute(&system, &focused_app) {
                            let pid = ax_pid(&app).ok_or("ax_focused_control_pid_unavailable")?;
                            unsafe {
                                AXUIElementSetMessagingTimeout(app.as_ptr(), AX_TIMEOUT_SECS);
                            }
                            let (non_activating, bundle) = app_info(pid, bundle_needed);
                            (pid, app, non_activating, bundle)
                        } else if let Some((pid, bundle)) = foreground(bundle_needed) {
                            let app = unsafe { Owned::new(AXUIElementCreateApplication(pid)) }
                                .ok_or("ax_application_element_unavailable")?;
                            unsafe {
                                AXUIElementSetMessagingTimeout(app.as_ptr(), AX_TIMEOUT_SECS);
                            }
                            let (non_activating, _) = app_info(pid, false);
                            (pid, app, non_activating, bundle)
                        } else {
                            return Err("ax_focused_control_unavailable");
                        };
                    let control =
                        attribute(&app, &focused).filter(|control| ax_pid(control) == Some(pid));
                    if let Some(control) = &control {
                        unsafe {
                            AXUIElementSetMessagingTimeout(control.as_ptr(), AX_TIMEOUT_SECS);
                        }
                    }
                    (pid, app, control, non_activating, bundle)
                };
            // Finder inline rename hosts its AXTextField in a borderless child window that
            // reports no AXFocusedWindow/AXWindow, while AXMainWindow still identifies the
            // owning Finder window and its title.
            let (window, used_main_window) = match attribute(&app, &window_name)
                .or_else(|| attribute(control.as_ref()?, &element_window))
            {
                Some(window) => (Some(window), false),
                None if control.is_some() => (attribute(&app, &main_window_name), true),
                None => (None, false),
            };
            if control.is_none() && window.is_none() {
                return Err("ax_focused_control_unavailable");
            }
            let frontmost_pid = non_activating
                .then(|| foreground(false).map(|(pid, _)| pid))
                .flatten();
            let title = if title_needed {
                window
                    .as_ref()
                    .and_then(|window| {
                        unsafe { AXUIElementSetMessagingTimeout(window.as_ptr(), AX_TIMEOUT_SECS) };
                        title(window, &title_name)
                    })
                    .or_else(|| {
                        // Sheets (such as Save/Open dialogs) can expose AXSheet as
                        // AXFocusedWindow without an AXTitle; inherit the main window's title.
                        if used_main_window {
                            return None;
                        }
                        let main = attribute(&app, &main_window_name)?;
                        unsafe { AXUIElementSetMessagingTimeout(main.as_ptr(), AX_TIMEOUT_SECS) };
                        title(&main, &title_name)
                    })
            } else {
                None
            };
            let observed = Instant::now();
            if published_sample
                .failure
                .is_some_and(|failure| observed >= failure.deadline())
                || previous
                    .as_ref()
                    .is_none_or(|(last_pid, last_control, last_window)| {
                        *last_pid != pid
                            || !same_ax_element(last_control, &control)
                            || !same_ax_element(last_window, &window)
                    })
            {
                revision += 1;
                previous = Some((pid, control, window));
            }
            Ok(Sample {
                pid,
                non_activating,
                frontmost_pid,
                bundle,
                focus: revision,
                title,
                started,
                time: observed,
            })
        };
        let changed = match lookup() {
            Ok(sample) => {
                let changed = published_sample.last.as_ref() != Some(&sample)
                    || published_sample.failure.is_some();
                if changed {
                    published_sample.last = Some(sample);
                    published_sample.failure = None;
                }
                changed
            }
            Err(reason) => {
                let was_none = published_sample.failure.is_none();
                published_sample
                    .failure
                    .get_or_insert_with(|| FocusFailure {
                        since: Instant::now(),
                        reason,
                    });
                was_none
            }
        };
        if changed && let Ok(mut target) = published.write() {
            *target = published_sample.clone();
        }
        thread::sleep(PROBE_INTERVAL);
    }
}

fn foreground(bundle_needed: bool) -> Option<(i32, Option<String>)> {
    autoreleasepool(|_| {
        let application = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        Some((
            application.processIdentifier(),
            if bundle_needed {
                application.bundleIdentifier().map(|id| id.to_string())
            } else {
                None
            },
        ))
    })
}

pub(crate) fn foreground_target() -> Option<crate::target_exclusion::TargetExclusion> {
    let self_pid = std::process::id() as i32;
    let panel = unsafe { Owned::new(AXUIElementCreateSystemWide()) }.and_then(|system| {
        unsafe { AXUIElementSetMessagingTimeout(system.as_ptr(), 0.02) };
        let focused_el =
            cf_string(c"AXFocusedUIElement").and_then(|name| attribute(&system, &name));
        let pid = focused_el
            .as_ref()
            .and_then(ax_pid)
            .or_else(|| {
                cf_string(c"AXFocusedApplication")
                    .and_then(|name| attribute(&system, &name))
                    .and_then(|app| ax_pid(&app))
            })?;
        if pid == self_pid {
            return None;
        }
        let (non_activating, app) = app_info(pid, true);
        non_activating.then_some((pid, app?, focused_el))
    });
    let (pid, app, non_activating, focused_el) = if let Some((pid, app, focused_el)) = panel {
        (pid, app, true, focused_el)
    } else {
        let (pid, app) = foreground(true)?;
        if pid == self_pid {
            return None;
        }
        (pid, app?, false, None)
    };
    let element = unsafe { Owned::new(AXUIElementCreateApplication(pid)) }?;
    unsafe { AXUIElementSetMessagingTimeout(element.as_ptr(), 0.02) };
    let window_name = cf_string(c"AXFocusedWindow")?;
    let main_window_name = cf_string(c"AXMainWindow")?;
    let element_window = cf_string(c"AXWindow")?;
    let title_name = cf_string(c"AXTitle")?;
    let title = attribute(&element, &window_name)
        .and_then(|window| title(&window, &title_name))
        .or_else(|| {
            focused_el
                .as_ref()
                .and_then(|el| attribute(el, &element_window))
                .and_then(|window| title(&window, &title_name))
        })
        .or_else(|| {
            attribute(&element, &main_window_name).and_then(|window| title(&window, &title_name))
        })
        .unwrap_or_default();
    if !non_activating && foreground(false)?.0 != pid {
        return None;
    }
    Some(crate::target_exclusion::TargetExclusion {
        app,
        title,
        class: String::new(),
    })
}

fn japanese_source(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    (id.contains("japanese") || id.contains("kotoeri") || id.contains("atok"))
        && !id.contains("roman")
        && !id.contains("alphanumeric")
}

enum Output {
    Sequence(Vec<KeyStroke>),
    Tap(u16, u64),
}

struct Runtime {
    has_layout: bool,
    us_keyboard: bool,
    start: Instant,
    settings: Settings,
    typing: Typing,
    help: Help,
    context: Context,
    focus: Option<(i32, u64)>,
    delivery_pid: Option<i32>,
    hosted_target_cache: Option<(i32, i32, bool)>,
    source: Option<String>,
    shortcut: bool,
    shortcut_held: BTreeSet<u16>,
    shortcut_actions: Vec<crate::shortcuts::Action>,
    tap: Ref,
    pressed: BTreeSet<Key>,
    virtual_thumbs: BTreeSet<Key>,
    captured_modifiers: u64,
    deferred: BTreeMap<Key, u64>,
    out: Vec<Output>,
    tap_disabled: bool,
    invalid_before: Option<Instant>,
    focus_unverified_until: Option<Instant>,
}

impl Runtime {
    fn new(settings: Settings, planes: Planes) -> Self {
        let context = Context {
            generation: 0,
            enabled: false,
        };
        let mut help = Help::default();
        help.index = planes.help.clone();
        help.position = settings.help.position;
        help.result_duration = settings.help.duration;
        Self {
            help,
            has_layout: planes.active,
            us_keyboard: planes.us_keyboard,
            virtual_thumbs: planes.virtual_thumbs.clone(),
            captured_modifiers: 0,
            start: Instant::now(),
            settings,
            typing: Typing::new(planes, context),
            context,
            focus: None,
            delivery_pid: None,
            hosted_target_cache: None,
            source: None,
            shortcut: false,
            shortcut_held: BTreeSet::new(),
            shortcut_actions: Vec::new(),
            tap: ptr::null_mut(),
            pressed: BTreeSet::new(),
            deferred: BTreeMap::new(),
            out: Vec::new(),
            tap_disabled: false,
            invalid_before: None,
            focus_unverified_until: None,
        }
    }

    fn now(&self) -> Time {
        self.start.elapsed().as_micros() as u64
    }

    fn observe_target(&mut self, target: Target, source: Option<String>, now: Instant) {
        if self
            .focus_unverified_until
            .is_some_and(|until| now >= until)
        {
            self.update(None, source.clone(), "focus_grace_expired");
        }
        match target {
            Target::Unverified {
                focus,
                until,
                reason,
            } if self.focus == Some(focus)
                && self.context.enabled
                && self.source == source
                && now < until =>
            {
                // Keep the input context while awaiting a fresh AX sample.
                // The run loop only sends queued output to a confirmed target.
                if self.focus_unverified_until.is_none() {
                    self.log_focus("focus_hold_started");
                    self.log_focus(reason);
                }
                self.focus_unverified_until = Some(until);
            }
            Target::Confirmed(focus) => {
                let reason = match self.focus {
                    Some((pid, _)) if pid != focus.0 => "foreground_pid_changed",
                    Some(_) => "focused_control_or_window_changed",
                    None => "focus_confirmed",
                };
                self.update(Some(focus), source, reason);
                if self.focus_unverified_until.take().is_some() {
                    self.log_focus("focus_hold_resumed");
                }
            }
            Target::Unverified { until, .. } => {
                let reason = if now >= until {
                    "focus_grace_expired"
                } else if self.source != source {
                    "input_source_changed"
                } else {
                    "focus_hold_context_mismatch"
                };
                self.update(None, source, reason);
            }
            Target::Unavailable(reason) => self.update(None, source, reason),
        }
    }

    fn log_focus(&self, status: &'static str) {
        self.typing.adapter(self.now(), self.context, status, 0, 0);
    }

    fn update(
        &mut self,
        focus: Option<(i32, u64)>,
        source: Option<String>,
        focus_reason: &'static str,
    ) {
        let source_allowed = self.settings.always || source.as_deref().is_some_and(japanese_source);
        let enabled = self.has_layout
            && self.settings.enabled
            && focus.is_some()
            && !self.shortcut
            && source_allowed;
        if self.focus != focus {
            self.help.cancel();
            self.delivery_pid = None;
            self.hosted_target_cache = None;
        }
        if self.focus != focus || self.source != source || self.context.enabled != enabled {
            let cause = if self.focus != focus {
                focus_reason
            } else if !self.settings.enabled {
                "conversion_paused"
            } else if !source_allowed {
                "ime_inactive_or_unverified"
            } else if self.source != source {
                "input_source_changed"
            } else {
                "ime_or_context_changed"
            };
            self.focus = focus;
            self.source = source;
            self.invalidate(enabled, cause);
        }
    }

    fn invalidate(&mut self, enabled: bool, cause: &'static str) {
        if self.focus_unverified_until.take().is_some() {
            // The following adapter event gives the concrete cancellation reason.
            self.log_focus("focus_hold_cancelled");
        }
        let discarded = self.out.len();
        self.out.clear();
        self.delivery_pid = None;
        self.typing.cancel_layers();
        self.context.generation = self.context.generation.wrapping_add(1);
        self.context.enabled = enabled;
        self.typing
            .adapter(self.now(), self.context, cause, discarded, 0);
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
        self.us_keyboard = planes.us_keyboard;
        self.context.generation = self.context.generation.wrapping_add(1);
        self.virtual_thumbs.clone_from(&planes.virtual_thumbs);
        self.typing.replace(planes);
    }

    fn step(&mut self, input: Input, ime_keys_enabled: bool) -> bool {
        self.step_at(self.now(), input, ime_keys_enabled)
    }

    fn step_at(&mut self, at: Time, input: Input, ime_keys_enabled: bool) -> bool {
        let out = &mut self.out;
        self.typing
            .step(at, self.context, input, ime_keys_enabled, |strokes| {
                out.push(Output::Sequence(strokes.to_vec()));
            })
    }

    fn resolve_event_target(&mut self, target: i32) -> Option<i32> {
        let (focus_pid, _) = self.focus?;
        if target == 0 || target == focus_pid {
            return Some(focus_pid);
        }
        if target < 0 {
            return None;
        }
        let allowed = match self.hosted_target_cache {
            Some((cached_focus, cached_target, allowed))
                if cached_focus == focus_pid && cached_target == target =>
            {
                allowed
            }
            _ => {
                let bundle_needed =
                    !self.settings.bundles.is_empty() || !self.settings.targets.is_empty();
                let (focus_policy, _) = app_policy_and_bundle(focus_pid, false);
                let (target_policy, target_bundle) =
                    app_policy_and_bundle(target, bundle_needed);
                let allowed = hosted_remote_target_allowed(
                    &self.settings,
                    focus_policy,
                    target_policy,
                    target_bundle.as_deref(),
                );
                self.hosted_target_cache = Some((focus_pid, target, allowed));
                allowed
            }
        };
        allowed.then_some(target)
    }

    fn modifier_changed(&mut self, code: u16, flags: u64, target: i32) -> bool {
        if let Some(side) = keys::modifier_side(code) {
            if self.captured_modifiers & side != 0 {
                if flags & side == 0 {
                    let visible = keys::visible_flags(flags, self.captured_modifiers);
                    self.keyboard(code, visible, true, false, target);
                    self.captured_modifiers &= !side;
                }
                return true;
            }
            if keys::normalized(code).is_some_and(|key| self.typing.is_pinky_shift(key)) {
                let visible = keys::visible_flags(flags, self.captured_modifiers);
                self.keyboard(code, visible, flags & side == 0, false, target);
                return false;
            }
            if flags & side != 0
                && self.resolve_event_target(target).is_some()
                && keys::normalized(code).is_some_and(|key| {
                    self.typing.is_ime_key(key)
                        || (self.context.enabled && self.virtual_thumbs.contains(&key))
                })
            {
                let visible = keys::visible_flags(flags, self.captured_modifiers | side);
                if visible & SHORTCUT == 0 && self.keyboard(code, visible, false, false, target) {
                    self.captured_modifiers |= side;
                    return true;
                }
            }
        }
        self.shortcut = keys::visible_flags(flags, self.captured_modifiers) & SHORTCUT != 0;
        if self.shortcut && self.context.enabled {
            self.invalidate(false, "shortcut");
        }
        false
    }

    fn management_shortcut(
        &mut self,
        code: u16,
        flags: u64,
        up: bool,
        repeat: bool,
        target: i32,
    ) -> bool {
        if self.shortcut_held.contains(&code) {
            if up {
                self.shortcut_held.remove(&code);
            }
            return true;
        }
        if !up && !repeat {
            let modifiers = Modifiers {
                ctrl: flags & CTRL != 0,
                alt: flags & ALT != 0,
                shift: flags & SHIFT != 0,
                win: flags & COMMAND != 0,
            };
            let action = self
                .settings
                .shortcuts
                .bindings()
                .find_map(|(action, shortcut)| {
                    (shortcut.key == code && shortcut.modifiers == modifiers).then_some(action)
                });
            if let Some(action) = action {
                self.shortcut_held.insert(code);
                self.invalidate(false, "shortcut");
                if action == crate::shortcuts::Action::LayoutHelp {
                    if self.settings.help.enabled
                        && self.settings.enabled
                        && self.has_layout
                        && let Some((pid, _)) = self.focus
                        && self.resolve_event_target(target).is_some()
                    {
                        self.help.start(pid as usize, code);
                    }
                } else {
                    self.help.cancel();
                    self.shortcut_actions.push(action);
                }
                return true;
            }
        }
        false
    }

    fn help_key(&mut self, code: u16, flags: u64, up: bool, target: i32) -> bool {
        if !self.help.captures_keys() {
            return false;
        }
        if target > 0 && self.focus.is_some() && self.resolve_event_target(target).is_none() {
            self.help.cancel();
        }
        // Pair releases by native code even for keys outside the layout.
        let key = Key(code);
        let input = if up {
            SearchKey::Ignore
        } else {
            match code {
                0x35 => SearchKey::Cancel,
                0x33 => SearchKey::Backspace,
                0x24 | 0x4c => SearchKey::Search,
                0x4e => SearchKey::Character('-'),
                0x41 => SearchKey::Character('.'),
                _ => ('a'..='z')
                    .chain(['-', ',', '.'])
                    .find(|letter| keys::from_char(*letter) == Some((code, false)))
                    .map_or(SearchKey::Other, SearchKey::Character),
            }
        };
        let held = keys::normalized(code).is_some_and(|key| self.pressed.contains(&key));
        self.help
            .search_key(key, code, input, up, held, flags & SHORTCUT != 0)
    }

    fn keyboard(&mut self, code: u16, flags: u64, up: bool, repeat: bool, target: i32) -> bool {
        self.shortcut = flags & SHORTCUT != 0;
        let resolved_target = self.resolve_event_target(target);
        let wrong_target = target > 0 && self.focus.is_some() && resolved_target.is_none();
        if self.context.enabled && (self.shortcut || wrong_target) {
            self.invalidate(
                false,
                if wrong_target {
                    "wrong_event_target"
                } else {
                    "shortcut"
                },
            );
        }
        if wrong_target {
            self.invalid_before = Some(Instant::now());
        } else if let Some(delivery_pid) = resolved_target {
            if self.delivery_pid.is_some_and(|prev| prev != delivery_pid) {
                let discarded = self.out.len();
                self.out.clear();
                self.typing.cancel_layers();
                self.context.generation = self.context.generation.wrapping_add(1);
                self.typing.adapter(
                    self.now(),
                    self.context,
                    "hosted_event_target_changed",
                    discarded,
                    0,
                );
            }
            self.delivery_pid = Some(delivery_pid);
        }
        let Some(key) = keys::normalized(code) else {
            if !up && self.typing.has_sequential_shifts() {
                self.invalidate(false, "unmapped_native_key");
            }
            return false;
        };
        let input = if up {
            self.pressed.remove(&key);
            Input::Up(key)
        } else if !repeat && self.pressed.insert(key) {
            Input::Down(key)
        } else {
            Input::Repeat(key)
        };
        if let Some(generation) = self.deferred.get(&key).copied() {
            if up {
                self.deferred.remove(&key);
            } else if generation == self.context.generation
                && !self.typing.suppress_unassigned_repeat(input, self.context)
            {
                self.out.push(Output::Tap(code, flags));
            }
            return true;
        }
        let ime_keys_enabled = self.has_layout
            && self.settings.enabled
            && !self.shortcut
            && resolved_target.is_some();
        if self.step(input, ime_keys_enabled) {
            return true;
        }
        let editing =
            matches!(code, SPACE | 0x24 | 0x30 | 0x33 | 0x73..=0x75 | 0x77 | 0x79 | 0x7b..=0x7e);
        if !up && editing {
            self.step(Input::Boundary, false);
        }
        if matches!(input, Input::Down(_))
            && self.context.enabled
            && (editing || self.typing.has_sequential_shifts() && !self.out.is_empty())
        {
            self.out.push(Output::Tap(code, flags));
            self.deferred.insert(key, self.context.generation);
            return true;
        }
        false
    }
}

unsafe extern "C" fn event_tap(_proxy: Ref, kind: u32, event: Ref, runtime: Ref) -> Ref {
    // The run loop and callback run on the same thread. The pointer remains
    // valid until the mach port is invalidated and its source removed.
    let state = unsafe { &mut *runtime.cast::<Runtime>() };
    if matches!(kind, TAP_TIMEOUT | TAP_DISABLED) {
        state.invalidate(
            false,
            if kind == TAP_TIMEOUT {
                "event_tap_timeout"
            } else {
                "event_tap_disabled"
            },
        );
        state.typing.reset_physical_state();
        state.pressed.clear();
        state.shortcut_held.clear();
        state.help.reset_keys();
        state.captured_modifiers = 0;
        state.deferred.clear();
        state.focus = None;
        state.delivery_pid = None;
        state.hosted_target_cache = None;
        state.invalid_before = Some(Instant::now());
        state.tap_disabled = kind == TAP_DISABLED;
        if kind == TAP_TIMEOUT {
            unsafe { CGEventTapEnable(state.tap, true) };
        }
        return event;
    }
    if event.is_null() || unsafe { CGEventGetIntegerValueField(event, FIELD_MARKER) } == MARKER {
        return event;
    }
    let flags = unsafe { CGEventGetFlags(event) };
    let visible = keys::visible_flags(flags, state.captured_modifiers);
    if visible != flags {
        unsafe { CGEventSetFlags(event, visible) };
    }
    if matches!(kind, LEFT_MOUSE_DOWN | RIGHT_MOUSE_DOWN)
        || state.typing.has_sequential_shifts() && POINTER_EDITS & (1u64 << kind) != 0
    {
        state.help.cancel();
        state.invalidate(false, "pointer_focus_change");
        state.invalid_before = Some(Instant::now());
        return event;
    }
    let code = unsafe { CGEventGetIntegerValueField(event, FIELD_KEY) } as u16;
    let pid = unsafe { CGEventGetIntegerValueField(event, FIELD_TARGET_PID) } as i32;
    let consumed = match kind {
        FLAGS_CHANGED => state.modifier_changed(code, flags, pid),
        KEY_DOWN | KEY_UP => {
            let repeat = unsafe { CGEventGetIntegerValueField(event, FIELD_REPEAT) } != 0;
            let up = kind == KEY_UP;
            let captured = state.management_shortcut(code, flags, up, repeat, pid)
                || state.help_key(code, visible, up, pid)
                || state.keyboard(code, visible, up, repeat, pid);
            if let Some(key) = keys::normalized(code) {
                let input = if up {
                    Input::Up(key)
                } else if repeat {
                    Input::Repeat(key)
                } else {
                    Input::Down(key)
                };
                state
                    .typing
                    .hook(state.now(), state.context, input, captured);
            }
            captured
        }
        _ => false,
    };
    if consumed { ptr::null_mut() } else { event }
}

fn modifiers(mods: Modifiers) -> u64 {
    (u64::from(mods.shift) * SHIFT)
        | (u64::from(mods.ctrl) * CTRL)
        | (u64::from(mods.alt) * ALT)
        | (u64::from(mods.win) * COMMAND)
}

fn post_key(pid: i32, code: u16, flags: u64, utf16: &[u16]) -> usize {
    let events = [true, false]
        .map(|down| unsafe { Owned::new(CGEventCreateKeyboardEvent(ptr::null_mut(), code, down)) });
    let [Some(down), Some(up)] = events else {
        return 0;
    };
    for (event, down) in [(down, true), (up, false)] {
        unsafe {
            CGEventSetFlags(event.as_ptr(), flags);
            CGEventSetIntegerValueField(event.as_ptr(), FIELD_MARKER, MARKER);
            CGEventSetIntegerValueField(event.as_ptr(), FIELD_REPEAT, 0);
            if down && !utf16.is_empty() {
                CGEventKeyboardSetUnicodeString(event.as_ptr(), utf16.len(), utf16.as_ptr());
            }
            CGEventPostToPid(pid, event.as_ptr());
        }
    }
    2
}

fn post_output(
    pid: i32,
    output: Vec<Output>,
    ordered: bool,
    us_keyboard: bool,
    target_is_current: impl Fn() -> bool,
) -> (usize, usize, bool) {
    let mut counts = (0, 0);
    let mut ime_switched = false;
    const UNMAPPED: u16 = u16::MAX;
    let post = |code, flags, text: &[u16], (requested, posted): &mut (usize, usize)| {
        *requested += 2;
        let count = if code == UNMAPPED || ordered && !target_is_current() {
            0
        } else {
            post_key(pid, code, flags, text)
        };
        *posted += count;
        !ordered || count == 2
    };
    'output: for item in output {
        match item {
            Output::Tap(code, flags) => {
                if !post(code, flags, &[], &mut counts) {
                    break;
                }
            }
            Output::Sequence(strokes) => {
                for stroke in strokes {
                    let flags = modifiers(stroke.mods);
                    let code = match stroke.key {
                        KeySpec::Char(c) => {
                            let sent =
                                if let Some((code, shift)) = keys::from_char_for(c, us_keyboard) {
                                    post(code, flags | (u64::from(shift) * SHIFT), &[], &mut counts)
                                } else {
                                    post(0, flags, c.encode_utf16(&mut [0; 2]), &mut counts)
                                };
                            if !sent {
                                break 'output;
                            }
                            continue;
                        }
                        KeySpec::DirectString(text) => {
                            for c in text.chars() {
                                if !post(0, flags, c.encode_utf16(&mut [0; 2]), &mut counts) {
                                    break 'output;
                                }
                            }
                            continue;
                        }
                        KeySpec::Scancode(scan, extended) => keys::native(scan, extended),
                        KeySpec::VirtualKey(vk) => keys::from_vk(vk),
                        KeySpec::ImeOn | KeySpec::ImeOff if us_keyboard => {
                            counts.0 += 1;
                            if !target_is_current()
                                || !select_ime_source(stroke.key == KeySpec::ImeOn)
                            {
                                break 'output;
                            }
                            counts.1 += 1;
                            ime_switched = true;
                            continue;
                        }
                        KeySpec::ImeOn => {
                            ime_switched = true;
                            Some(0x68) // JIS Kana
                        }
                        KeySpec::ImeOff => {
                            ime_switched = true;
                            Some(0x66) // JIS Eisu
                        }
                    };
                    if !post(code.unwrap_or(UNMAPPED), flags, &[], &mut counts) {
                        break 'output;
                    }
                }
            }
        }
    }
    (counts.0, counts.1, ime_switched)
}

fn current_target(
    settings: &Settings,
    shared: &SharedSample,
    invalid_before: Option<Instant>,
) -> Target {
    // The monitor holds the lock only while publishing a completed sample.
    let Ok(sample) = shared.read().map(|sample| sample.clone()) else {
        return Target::Unavailable("focus_sample_lock_failed");
    };
    let needs_bundle = (!settings.bundles.is_empty() || !settings.targets.is_empty())
        && !sample.last.as_ref().is_some_and(|last| last.non_activating);
    let foreground = foreground(needs_bundle);
    classify_target(
        settings,
        &sample,
        foreground,
        invalid_before,
        Instant::now(),
    )
}

fn classify_target(
    settings: &Settings,
    sample: &FocusSample,
    foreground: Option<(i32, Option<String>)>,
    invalid_before: Option<Instant>,
    now: Instant,
) -> Target {
    let Some(last) = &sample.last else {
        return Target::Unavailable("no_focus_sample");
    };
    // Non-activating accessory panels (e.g. Spotlight / Siri) can own keyboard
    // focus while the previous regular app remains frontmost.
    let (pid, bundle) = if last.non_activating {
        let fg_pid = foreground.as_ref().map(|(pid, _)| *pid);
        if fg_pid != Some(last.pid) && fg_pid != last.frontmost_pid {
            return Target::Unavailable("foreground_pid_mismatch");
        }
        (last.pid, last.bundle.as_deref())
    } else if let Some((pid, bundle)) = &foreground {
        (*pid, bundle.as_deref())
    } else {
        return Target::Unavailable("foreground_app_unavailable");
    };
    if last.pid != pid {
        return Target::Unavailable("foreground_pid_mismatch");
    }
    if now.duration_since(last.time) > MAX_SAMPLE_AGE {
        return Target::Unavailable("focus_sample_stale");
    }
    if invalid_before.is_some_and(|time| last.started < time) {
        return Target::Unavailable("focus_sample_predates_invalidation");
    }
    if !settings.bundles.is_empty() || !settings.targets.is_empty() {
        let Some(bundle) = bundle else {
            return Target::Unavailable("foreground_bundle_unavailable");
        };
        if settings.bundles.contains(&bundle.to_lowercase()) {
            return Target::Unavailable("foreground_bundle_excluded");
        }
        for rule in settings.targets.iter().filter(|rule| rule.app == bundle) {
            if rule.title.is_empty() {
                return Target::Unavailable("foreground_target_excluded");
            }
            let Some(title) = last.title.as_deref() else {
                return Target::Unavailable("focused_window_title_unavailable");
            };
            if title.contains(&rule.title) {
                return Target::Unavailable("foreground_target_excluded");
            }
        }
    }
    if !settings.titles.is_empty() {
        let Some(title) = last.title.as_ref().map(|title| title.to_lowercase()) else {
            return Target::Unavailable("focused_window_title_unavailable");
        };
        if settings.titles.iter().any(|rule| title.contains(rule)) {
            return Target::Unavailable("focused_window_title_excluded");
        }
    }
    let focus = (pid, last.focus);
    if let Some(failure) = sample.failure {
        let until = failure.deadline();
        if now < until {
            Target::Unverified {
                focus,
                until,
                reason: failure.reason,
            }
        } else {
            Target::Unavailable("focus_grace_expired")
        }
    } else {
        Target::Confirmed(focus)
    }
}

fn parse_live(text: &str) -> Result<(Selection, LiveOptions), Box<dyn std::error::Error>> {
    let config = Settings::parse(text)?;
    let options = config.live_options();
    Ok((config.selection, options))
}

pub(crate) fn parse_selection(text: &str) -> Result<Selection, Box<dyn std::error::Error>> {
    Ok(parse_live(text)?.0)
}

mod permission_guide;
pub(crate) mod startup;
mod tray;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PermissionPane {
    Accessibility,
    InputMonitoring,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PermissionStatus {
    accessibility: bool,
    input_monitoring: bool,
}

impl PermissionStatus {
    fn all_granted(self) -> bool {
        self.accessibility && self.input_monitoring
    }

    fn missing_pane(self) -> Option<PermissionPane> {
        if !self.accessibility {
            Some(PermissionPane::Accessibility)
        } else if !self.input_monitoring {
            Some(PermissionPane::InputMonitoring)
        } else {
            None
        }
    }
}

fn permission_status() -> PermissionStatus {
    unsafe {
        PermissionStatus {
            accessibility: AXIsProcessTrusted() && CGPreflightPostEventAccess(),
            input_monitoring: CGPreflightListenEventAccess(),
        }
    }
}

fn missing_permission() -> Option<PermissionPane> {
    permission_status().missing_pane()
}

fn open_permission_settings(pane: Option<PermissionPane>) -> std::io::Result<()> {
    const PRIVACY: &str = "x-apple.systempreferences:com.apple.preference.security";
    let anchor = match pane {
        Some(PermissionPane::Accessibility) => "Privacy_Accessibility",
        Some(PermissionPane::InputMonitoring) => "Privacy_ListenEvent",
        None => "Privacy",
    };
    for url in [format!("{PRIVACY}?{anchor}"), PRIVACY.to_owned()] {
        if Command::new("/usr/bin/open").arg(url).status()?.success() {
            return Ok(());
        }
    }
    Err(std::io::Error::other(
        "could not open macOS privacy settings",
    ))
}

fn request_permissions(pane: PermissionPane) -> std::io::Result<()> {
    // Request from the resident process, which owns the event tap.
    unsafe {
        match pane {
            PermissionPane::Accessibility => {
                if !AXIsProcessTrusted() {
                    request_accessibility_access();
                } else if !CGPreflightPostEventAccess() {
                    CGRequestPostEventAccess();
                }
            }
            PermissionPane::InputMonitoring => {
                if !CGPreflightListenEventAccess() {
                    CGRequestListenEventAccess();
                }
            }
        }
    }
    // macOS can suppress a repeated permission prompt.
    open_permission_settings(Some(pane))
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [command, path, on, permissions] = args.as_slice()
        && command == "--menu-bar"
    {
        return tray::run(path.into(), on == "true", permissions == "true");
    }
    if args == [OsStr::new("--help")] {
        println!(
            "Usage: kikyo2 --settings [settings-file]\n       kikyo2 [settings-file | --request-permissions]\n       kikyo2 --show-effective [settings-file]\n       kikyo2 --replay-diagnostic <report.json>\n       kikyo2 --migrate-legacy <settings.json> <new-settings.ini>\n       kikyo2 --migrate-statistics <analytics.json> <settings.ini> [map]\n       kikyo2 --login-startup status|disable|enable [settings-file]\nprofile=shingeta|shingeta-kana|naginata-horizontal|naginata-vertical|shingetsu\nor layout=path-to-layout\nor active-layout=id with [layout.id] sections\nime=source|always\nexclude-bundle=bundle-id\nexclude-title=title-fragment"
        );
        return Ok(());
    }
    if args == [OsStr::new("--request-permissions")] {
        let Some(pane) = missing_permission() else {
            return Ok(());
        };
        request_permissions(pane)?;
        return Err("enable Kikyo2 under Accessibility and Input Monitoring in System Settings, then restart".into());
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
        _ => return Err("expected a settings file or --help".into()),
    };
    use crate::resident_instance::ResidentInstance;
    let _instance = match ResidentInstance::acquire() {
        Ok(instance) => instance,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::write(ResidentInstance::focus_request_path()?, [])?;
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    let initial_permissions = permission_status();
    let permissions = initial_permissions.all_granted();
    let (initial, planes, needs_settings) = crate::profile::LiveSnapshot::initial(
        &config.selection,
        path.as_deref(),
        config.live_options(),
    );
    let mut state = Box::new(Runtime::new(config, planes));
    let path = path.ok_or("missing settings path")?;
    state.typing.start_statistics(&path);
    let tray = tray::Tray::start(&path, state.settings.enabled, permissions)?;
    tray.set_permission_status(initial_permissions);
    tray.set_layout_label(&initial.layout_label);
    if needs_settings {
        tray.open_settings();
    }
    let updates = Updates::watch(path, initial, parse_live, || {});
    let tap = if permissions {
        Some(
            unsafe {
                Owned::new(CGEventTapCreate(
                    ANNOTATED_SESSION,
                    0,
                    0,
                    (1 << KEY_DOWN) | (1 << KEY_UP) | (1 << FLAGS_CHANGED) | POINTER_EDITS,
                    event_tap,
                    (&mut *state as *mut Runtime).cast(),
                ))
            }
            .ok_or("could not create the macOS keyboard Event Tap")?,
        )
    } else {
        eprintln!(
            "Kikyo2: grant Accessibility and Input Monitoring permissions in System Settings, then restart; use --request-permissions to request access"
        );
        None
    };
    let shared = SharedSample::default();
    let stop = Arc::new(AtomicBool::new(false));
    let title_needed = !state.settings.titles.is_empty()
        || state
            .settings
            .targets
            .iter()
            .any(|rule| !rule.title.is_empty());
    let bundle_needed = !state.settings.bundles.is_empty() || !state.settings.targets.is_empty();
    let monitor = {
        let shared = shared.clone();
        let stop = stop.clone();
        thread::spawn(move || monitor_focus(shared, stop, title_needed, bundle_needed))
    };
    let loop_ref = unsafe { CFRunLoopGetCurrent() };
    let mode = unsafe { kCFRunLoopDefaultMode };
    let source = if let Some(tap) = &tap {
        state.tap = tap.as_ptr();
        let source = unsafe {
            Owned::new(CFMachPortCreateRunLoopSource(
                ptr::null_mut(),
                tap.as_ptr(),
                0,
            ))
        }
        .ok_or("could not attach the macOS Event Tap to the run loop")?;
        unsafe {
            CFRunLoopAddSource(loop_ref, source.as_ptr(), mode);
            CGEventTapEnable(tap.as_ptr(), true);
        }
        Some(source)
    } else {
        None
    };
    eprintln!("Kikyo2 running. Ctrl+C to stop.");
    let mut source_id = input_source();
    let mut current_permissions = initial_permissions;
    let mut next_probe = Instant::now();
    let mut next_permission_probe = next_probe;
    let mut help_popup = help_popup::Popup::default();
    while !state.tap_disabled {
        for action in std::mem::take(&mut state.shortcut_actions) {
            use crate::shortcuts::Action;
            match action {
                Action::Next => updates.request_next(),
                Action::Toggle => {
                    state.settings.enabled = !state.settings.enabled;
                    state.help.cancel();
                    state.invalidate(false, "conversion_toggled");
                    tray.set_enabled(state.settings.enabled);
                }
                Action::Settings => tray.open_settings(),
                Action::LayoutHelp => {}
            }
        }
        if let Ok(action) = tray.commands.try_recv() {
            match action {
                tray::Action::Exit => break,
                tray::Action::Toggle => {
                    state.settings.enabled = !state.settings.enabled;
                    state.help.cancel();
                    state.invalidate(false, "conversion_toggled");
                    tray.set_enabled(state.settings.enabled);
                }
                tray::Action::Select(id) => updates.request_select(id),
                tray::Action::Reload => updates.request_reload(),
                tray::Action::RequestPermissions(pane) => {
                    let status = permission_status();
                    if status != current_permissions {
                        tray.set_permission_status(status);
                        current_permissions = status;
                    }
                    let target = pane.or_else(|| status.missing_pane());
                    let result = match target {
                        Some(pane) => request_permissions(pane),
                        None => open_permission_settings(None),
                    };
                    if let Err(error) = result {
                        eprintln!("Kikyo2 permissions: {error}");
                    }
                    tray.show_permission_guide(target, status);
                }
            }
        }
        if let Some(Ok(update)) = updates.latest() {
            state.settings.always = update.options.ime == LiveIme::Always;
            state.settings.shortcuts = update.options.shortcuts;
            state.settings.help.enabled = update.options.help_enabled;
            state.help.position = update.options.help_position;
            state.help.result_duration = update.options.help_duration;
            state.replace(update.planes);
            tray.set_layout_label(&update.layout_label);
        }
        let now = Instant::now();
        if now >= next_probe {
            source_id = input_source();
            next_probe = now + PROBE_INTERVAL;
        }
        if now >= next_permission_probe {
            next_permission_probe = now + Duration::from_secs(1);
            let status = permission_status();
            if status != current_permissions {
                tray.set_permission_status(status);
                current_permissions = status;
            }
        }
        let target = current_target(&state.settings, &shared, state.invalid_before);
        state.observe_target(target, source_id.clone(), Instant::now());
        let pid = state.focus.map_or(0, |(pid, _)| pid);
        if let Some(content) = state.help.content(pid as usize) {
            autoreleasepool(|_| match content {
                Some(text) => help_popup.show(pid, &text, state.help.position),
                None => help_popup.hide(),
            });
        }
        state.step(Input::Clock, false);
        if let Target::Confirmed((pid, _)) = target
            && !state.out.is_empty()
        {
            let post_pid = state.delivery_pid.unwrap_or(pid);
            // Re-read source and focus before posting, including changes that
            // occurred between the callback and this part of the run loop.
            source_id = input_source();
            let checked = current_target(&state.settings, &shared, state.invalid_before);
            state.observe_target(checked, source_id.clone(), Instant::now());
            if checked == target && !state.out.is_empty() {
                let trace = state.typing.delivery_ticket();
                let ordered = state.typing.has_sequential_shifts();
                let (requested, posted, ime_switched) = post_output(
                    post_pid,
                    std::mem::take(&mut state.out),
                    ordered,
                    state.us_keyboard,
                    || current_target(&state.settings, &shared, state.invalid_before) == checked,
                );
                if ime_switched {
                    source_id = input_source();
                    next_probe = Instant::now();
                    state.observe_target(checked, source_id.clone(), Instant::now());
                }
                if ordered && requested != posted {
                    state.invalidate(false, "ordered_output_incomplete");
                }
                if let Some(ticket) = trace {
                    state.typing.record_delivery(
                        &ticket,
                        crate::diagnostic::Event::Adapter {
                            at: state.now(),
                            generation: state.context.generation,
                            status: "cg_event_posted_unconfirmed".into(),
                            requested,
                            accepted: posted,
                            os_error: None,
                            windows_input: None,
                        },
                    );
                }
            }
        }
        let wait = state
            .typing
            .next_deadline()
            .map_or(PROBE_INTERVAL, |deadline| {
                Duration::from_micros(deadline.saturating_sub(state.now())).min(PROBE_INTERVAL)
            });
        let wait = state.focus_unverified_until.map_or(wait, |until| {
            wait.min(until.saturating_duration_since(Instant::now()))
        });
        // A nonzero wait lets the run loop deliver new events at an exact deadline.
        if source.is_some() {
            if matches!(
                unsafe { CFRunLoopRunInMode(mode, wait.as_secs_f64().max(0.000_001), 1) },
                1 | 2
            ) {
                break;
            }
        } else {
            thread::sleep(wait);
        }
    }
    if let (Some(tap), Some(source)) = (&tap, &source) {
        unsafe {
            CGEventTapEnable(tap.as_ptr(), false);
            CFMachPortInvalidate(tap.as_ptr());
            CFRunLoopRemoveSource(loop_ref, source.as_ptr(), mode);
        }
    }
    stop.store(true, Relaxed);
    let _ = monitor.join();
    if state.tap_disabled {
        return Err("macOS disabled the keyboard Event Tap; check permissions and restart".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ime_remap_uses_the_active_registration_keyboard_map() {
        let load = |map| {
            Settings::parse(&format!("profile=shingeta\nkeymap={map}"))
                .unwrap()
                .selection
                .read(None)
                .unwrap()
                .compile()
                .unwrap()
        };
        let mut state = Runtime::new(Settings::parse("").unwrap(), load("jis106"));
        assert!(!state.us_keyboard);
        state.replace(load("us101"));
        assert!(state.us_keyboard);
        state.replace(load("jis106"));
        assert!(!state.us_keyboard);
    }

    #[test]
    fn non_activating_panel_focus_is_accepted_over_the_frontmost_app() {
        let now = Instant::now();
        let mut sample = FocusSample {
            last: Some(Sample {
                pid: 20,
                non_activating: true,
                frontmost_pid: Some(10),
                bundle: Some("com.apple.campo".into()),
                focus: 1,
                title: None,
                started: now,
                time: now,
            }),
            failure: None,
        };
        let settings = Settings::parse("exclude-bundle=com.example.Editor").unwrap();
        let classify = |settings: &Settings, sample: &FocusSample, fg, at| {
            classify_target(settings, sample, fg, None, at)
        };
        assert!(matches!(
            classify(&settings, &sample, Some((10, Some("com.example.Editor".into()))), now),
            Target::Confirmed((20, 1))
        ));
        assert!(matches!(
            classify(&settings, &sample, Some((20, None)), now),
            Target::Confirmed((20, 1))
        ));
        assert!(matches!(
            classify(&settings, &sample, Some((30, None)), now),
            Target::Unavailable("foreground_pid_mismatch")
        ));
        assert!(matches!(
            classify_target(
                &settings,
                &sample,
                Some((10, None)),
                Some(now + PROBE_INTERVAL),
                now,
            ),
            Target::Unavailable("focus_sample_predates_invalidation")
        ));
        let excluded = Settings::parse("exclude-bundle=com.apple.campo").unwrap();
        assert!(matches!(
            classify(&excluded, &sample, Some((10, None)), now),
            Target::Unavailable("foreground_bundle_excluded")
        ));
        assert!(matches!(
            classify(&settings, &sample, Some((10, None)), now + MAX_SAMPLE_AGE + PROBE_INTERVAL),
            Target::Unavailable("focus_sample_stale")
        ));
        sample.last.as_mut().unwrap().non_activating = false;
        assert!(matches!(
            classify(&settings, &sample, Some((10, Some("com.example.Editor".into()))), now),
            Target::Unavailable("foreground_pid_mismatch")
        ));
    }

    #[test]
    fn slow_fallback_sample_uses_completion_for_staleness_and_start_for_invalidation() {
        let start = Instant::now();
        let completed = start + Duration::from_millis(80);
        let sample = FocusSample {
            last: Some(Sample {
                pid: 10,
                non_activating: false,
                frontmost_pid: None,
                bundle: None,
                focus: 1,
                title: None,
                started: start,
                time: completed,
            }),
            failure: None,
        };
        let settings = Settings::parse("").unwrap();
        // 150ms after start (> MAX_SAMPLE_AGE), but only 70ms after completion (< MAX_SAMPLE_AGE).
        let check_at = start + Duration::from_millis(150);
        assert!(matches!(
            classify_target(&settings, &sample, Some((10, None)), None, check_at),
            Target::Confirmed((10, 1))
        ));
        // An invalidation that occurred after `started` (even before `completed`) rejects the sample.
        assert!(matches!(
            classify_target(
                &settings,
                &sample,
                Some((10, None)),
                Some(start + Duration::from_millis(10)),
                check_at,
            ),
            Target::Unavailable("focus_sample_predates_invalidation")
        ));
    }

    #[test]
    fn hosted_remote_target_policy_and_exclusions_are_enforced() {
        let settings = Settings::parse("").unwrap();
        assert!(hosted_remote_target_allowed(
            &settings,
            Some(AppPolicy::Regular),
            Some(AppPolicy::Prohibited),
            Some("com.apple.appkit.xpc.openAndSavePanelService"),
        ));
        assert!(!hosted_remote_target_allowed(
            &settings,
            Some(AppPolicy::Regular),
            Some(AppPolicy::Regular),
            Some("com.example.Other"),
        ));
        assert!(!hosted_remote_target_allowed(
            &settings,
            Some(AppPolicy::Regular),
            Some(AppPolicy::Accessory),
            Some("com.apple.campo"),
        ));
        assert!(!hosted_remote_target_allowed(
            &settings,
            Some(AppPolicy::Accessory),
            Some(AppPolicy::Prohibited),
            Some("com.apple.appkit.xpc.openAndSavePanelService"),
        ));

        let excluded_other = Settings::parse("exclude-bundle=com.example.Editor").unwrap();
        assert!(hosted_remote_target_allowed(
            &excluded_other,
            Some(AppPolicy::Regular),
            Some(AppPolicy::Prohibited),
            Some("com.apple.appkit.xpc.openAndSavePanelService"),
        ));
        assert!(!hosted_remote_target_allowed(
            &excluded_other,
            Some(AppPolicy::Regular),
            Some(AppPolicy::Prohibited),
            None,
        ));

        let excluded_panel =
            Settings::parse("exclude-bundle=com.apple.appkit.xpc.openAndSavePanelService").unwrap();
        assert!(!hosted_remote_target_allowed(
            &excluded_panel,
            Some(AppPolicy::Regular),
            Some(AppPolicy::Prohibited),
            Some("com.apple.appkit.xpc.openAndSavePanelService"),
        ));

        let excluded_target = Settings::parse(
            r#"exclude-target={"app":"com.apple.appkit.xpc.openAndSavePanelService","title":"Save"}"#,
        )
        .unwrap();
        assert!(!hosted_remote_target_allowed(
            &excluded_target,
            Some(AppPolicy::Regular),
            Some(AppPolicy::Prohibited),
            Some("com.apple.appkit.xpc.openAndSavePanelService"),
        ));
    }

    #[test]
    fn hosted_remote_target_routes_delivery_and_resets_on_transition() {
        let settings = Settings::parse("ime=always\nprofile=shingeta").unwrap();
        let planes = settings.selection.read(None).unwrap().compile().unwrap();
        let mut state = Runtime::new(settings, planes);
        state.observe_target(Target::Confirmed((100, 1)), None, Instant::now());
        // Simulate a verified Prohibited XPC remote view (e.g. openAndSavePanelService) hosted by pid 100.
        state.hosted_target_cache = Some((100, 200, true));

        let k = keys::from_char('k').unwrap().0;
        assert!(state.keyboard(k, 0, false, false, 200));
        assert!(state.keyboard(k, 0, true, false, 200));
        assert!(state.context.enabled);
        assert_eq!(state.delivery_pid, Some(200));
        assert_eq!(output_chars(&state.out), "i");

        // Switching back to the host pid discards any unposted output queued for the XPC pid.
        assert!(state.keyboard(k, 0, false, false, 100));
        assert_eq!(state.delivery_pid, Some(100));
        assert!(state.out.is_empty());
        assert!(state.keyboard(k, 0, true, false, 100));
        assert_eq!(output_chars(&state.out), "i");
    }

    #[test]
    fn zero_target_pid_does_not_invalidate_active_focus() {
        let settings = Settings::parse("ime=always\nprofile=shingeta").unwrap();
        let planes = settings.selection.read(None).unwrap().compile().unwrap();
        let mut state = Runtime::new(settings, planes);
        state.observe_target(Target::Confirmed((42, 1)), None, Instant::now());
        let generation = state.context.generation;
        let k = keys::from_char('k').unwrap().0;
        assert!(state.keyboard(k, 0, false, false, 0));
        assert!(state.keyboard(k, 0, true, false, 0));
        assert_eq!(state.context.generation, generation);
        assert_eq!(output_chars(&state.out), "i");
        state.out.clear();
        assert!(!state.keyboard(k, 0, false, false, 99));
        assert!(!state.context.enabled);
    }

    #[test]
    fn layout_help_capture_keeps_search_keys_out_of_normal_typing() {
        let config = "layout-help-enabled=true\nshortcut-layout-help=Control+Shift+KeyH";
        let settings = Settings::parse(config).unwrap();
        let planes = crate::profile::Snapshot::File {
            path: "新下駄配列.kky".into(),
            bytes: include_bytes!("../../../../layout/新下駄配列.kky").to_vec(),
        }
        .compile_for_runtime(true)
        .unwrap();
        let mut state = Runtime::new(settings, planes);
        state.focus = Some((42, 1));
        let h = keys::from_char('h').unwrap().0;
        assert!(state.management_shortcut(h, CTRL | SHIFT, false, false, 42));
        assert!(state.management_shortcut(h, 0, true, false, 42));
        for (query, expected) in [
            ("do", "ど → S + I"),
            (",", "、 →"),
            (".", "。 →"),
            ("-", "ー → Q"),
        ] {
            for letter in query.chars() {
                let code = keys::from_char(letter).unwrap().0;
                assert!(state.help_key(code, 0, false, 42));
                assert!(state.help_key(code, 0, true, 42));
            }
            assert!(state.help.content(42).flatten().unwrap().contains(expected));
            assert!(!state.help_key(h, 0, false, 42));
            state.help.start(42, h);
        }
        assert!(
            !Settings::parse("layout-help-enabled=false\nshortcut-layout-help=Control+Shift+KeyH")
                .unwrap()
                .help
                .enabled
        );
    }

    #[test]
    fn japanese_source_identifiers_exclude_ascii_modes() {
        assert!(japanese_source("com.apple.inputmethod.Kotoeri.Japanese"));
        assert!(japanese_source("com.google.inputmethod.Japanese.base"));
        assert!(!japanese_source("com.apple.inputmethod.Kotoeri.Roman"));
        assert!(!japanese_source("com.apple.keylayout.US"));
    }

    #[test]
    fn option_thumb_preserves_other_option_and_drains_release_after_reload() {
        let settings = Settings::parse("ime=always\nprofile=shingeta").unwrap();
        let planes = crate::profile::Snapshot::File {
            path: "extended.kky".into(),
            bytes: concat!(
                "[機能キー]\n左Alt,拡張1\n[ローマ字シフト無し]\na\n[拡張親指シフト1]\nb\n",
                "[桔梗設定]\nthumb.ext1.key=extended1\n",
                "thumb.ext1.mode=held\nthumb.ext1.tap=space\n",
            )
            .as_bytes()
            .to_vec(),
        }
        .compile()
        .unwrap();
        let base = settings.selection.read(None).unwrap().compile().unwrap();
        let mut state = Runtime::new(settings, planes);
        state.observe_target(Target::Confirmed((10, 1)), None, Instant::now());
        let left = keys::modifier_side(0x3a).unwrap();
        let right = keys::modifier_side(0x3d).unwrap();
        assert!(state.modifier_changed(0x3a, ALT | left, 10));
        assert_eq!(state.captured_modifiers, left);
        assert!(!state.modifier_changed(0x3d, ALT | left | right, 10));
        assert!(!state.context.enabled);
        state.replace(base);
        assert!(state.modifier_changed(0x3a, ALT | right, 10));
        assert_eq!(state.captured_modifiers, 0);
        assert!(state.out.is_empty());
        assert!(!state.modifier_changed(0x3d, 0, 10));
        state.observe_target(Target::Confirmed((10, 1)), None, Instant::now());
        assert!(state.context.enabled);
        assert!(!state.modifier_changed(0x3a, ALT | left, 10));
    }

    #[test]
    fn shingeta_nyuu_survives_a_transient_ax_failure_from_diagnostic() {
        use kikyo_core::Timing;

        // Relative microseconds from the first O-down in the macOS 0.1.3
        // diagnostic. The second run has the same gap after にゅ, before J-down.
        for (t_down, j_down, t_up, o_up, gap_start, recovery, j_up) in [
            (81, 84_590, 95_586, 100_050, 115_765, 131_880, 213_952),
            (2_226, 318_005, 114_259, 92_264, 130_175, 146_687, 435_353),
        ] {
            let mut scenarios = vec![
                (1, recovery, j_up),
                (2, recovery, j_up),
                (1, recovery + 60_000, j_up),
            ];
            if j_down < gap_start {
                // Also exercise a release during the gap, before output may be posted.
                scenarios.extend([(1, recovery, gap_start + 1), (2, recovery, gap_start + 1)]);
            }
            for (recovered_focus, recovery_at, release_at) in scenarios {
                let settings = Settings::parse("ime=always\nprofile=shingeta").unwrap();
                let mut planes = settings.selection.read(None).unwrap().compile().unwrap();
                planes.timing = Timing::Lead {
                    maximum_percent: 50,
                };
                let mut state = Runtime::new(settings, planes);
                let start = Instant::now();
                let mut sample = FocusSample::default();
                let focus_sample = |at, focus| FocusSample {
                    last: Some(Sample {
                        pid: 10,
                        non_activating: false,
                        frontmost_pid: None,
                        bundle: None,
                        focus,
                        title: None,
                        started: start + Duration::from_micros(at),
                        time: start + Duration::from_micros(at),
                    }),
                    failure: None,
                };
                let observe = |state: &mut Runtime, sample: &FocusSample, at| {
                    let now = start + Duration::from_micros(at);
                    let target = classify_target(&state.settings, sample, Some((10, None)), None, now);
                    state.observe_target(target, None, now);
                    target
                };
                let mut events = [
                    (0, Some(Input::Down(Key(24)))),
                    (t_down, Some(Input::Down(Key(20)))),
                    (j_down, Some(Input::Down(Key(36)))),
                    (t_up, Some(Input::Up(Key(20)))),
                    (o_up, Some(Input::Up(Key(24)))),
                    (gap_start, None),
                    (recovery_at, None),
                    (release_at, Some(Input::Up(Key(36)))),
                ];
                events.sort_by_key(|event| event.0);
                for (at, input) in events {
                    if at == gap_start {
                        assert_eq!(output_chars(&state.out), "nilyu");
                        state.out.clear(); // The diagnostic records posting before the gap.
                        sample.failure = Some(FocusFailure {
                            since: start + Duration::from_micros(at),
                            reason: "ax_focused_control_unavailable",
                        });
                        assert!(matches!(
                            observe(&mut state, &sample, at),
                            Target::Unverified { .. }
                        ));
                    } else if at == recovery_at {
                        sample = focus_sample(at, recovered_focus);
                        assert!(matches!(
                            observe(&mut state, &sample, at),
                            Target::Confirmed(_)
                        ));
                    } else {
                        if sample.failure.is_none() {
                            let focus = sample.last.as_ref().map_or(1, |last| last.focus);
                            sample = focus_sample(at, focus);
                            observe(&mut state, &sample, at);
                        }
                        assert!(state.step_at(at, input.unwrap(), true));
                        if at == release_at && at < recovery_at {
                            assert_eq!(output_chars(&state.out), "u");
                            assert!(matches!(
                                observe(&mut state, &sample, at),
                                Target::Unverified { .. }
                            ));
                        }
                    }
                }
                let same_focus_in_time = recovered_focus == 1 && recovery_at == recovery;
                let expected = if j_down > recovery_at || same_focus_in_time {
                    "u"
                } else {
                    ""
                };
                assert_eq!(output_chars(&state.out), expected);
            }
        }
    }

    fn output_chars(output: &[Output]) -> String {
        output
            .iter()
            .flat_map(|item| {
                let Output::Sequence(strokes) = item else {
                    panic!("expected a sequence")
                };
                strokes.iter().map(|stroke| {
                    let KeySpec::Char(c) = stroke.key else {
                        panic!("expected a character")
                    };
                    c
                })
            })
            .collect()
    }

    #[test]
    fn shingeta_ku_gets_the_full_grace_period_after_ax_failure() {
        let settings = Settings::parse("ime=always\nprofile=shingeta").unwrap();
        let mut planes = settings.selection.read(None).unwrap().compile().unwrap();
        planes.timing = kikyo_core::Timing::Lead {
            maximum_percent: 50,
        };
        let mut state = Runtime::new(settings, planes);

        // Relative times from H-down in the diagnostic for にゅうりょく.
        let start = Instant::now();
        let at = |us| start + Duration::from_micros(us);
        let mut sample = FocusSample {
            last: Some(Sample {
                pid: 10,
                non_activating: false,
                frontmost_pid: None,
                bundle: None,
                focus: 1,
                title: None,
                // The report omits AX timestamps. Use an age that reproduces
                // the old deadline expiring just before the 13.744 ms recovery.
                started: start - Duration::from_micros(13_000),
                time: start - Duration::from_micros(13_000),
            }),
            failure: None,
        };
        let observe = |state: &mut Runtime, sample: &FocusSample, now| {
            let target = classify_target(&state.settings, sample, Some((10, None)), None, now);
            state.observe_target(target, None, now);
            target
        };
        observe(&mut state, &sample, at(0));
        assert!(state.step_at(0, Input::Down(Key(35)), true));
        assert!(state.out.is_empty());

        sample.failure = Some(FocusFailure {
            since: at(33_979),
            reason: "ax_focused_control_unavailable",
        });
        let target = observe(&mut state, &sample, at(33_979));
        assert!(matches!(target, Target::Unverified { until, .. } if until == at(93_979)));
        let generation = state.context.generation;

        sample.last.as_mut().unwrap().time = at(47_723);
        sample.failure = None;
        observe(&mut state, &sample, at(47_723));
        assert_eq!(state.context.generation, generation);
        assert!(state.step_at(94_952, Input::Up(Key(35)), true));
        assert_eq!(output_chars(&state.out), "ku");
    }

    #[test]
    fn diagnostic_records_focus_hold_transitions_and_cancellation_reason() {
        use crate::telemetry;

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("kikyo-focus-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let config = directory.join("settings.ini");
        std::fs::write(&config, "").unwrap();

        let settings = Settings::parse("ime=always\nprofile=shingeta").unwrap();
        let planes = settings.selection.read(None).unwrap().compile().unwrap();
        let mut state = Runtime::new(settings, planes);
        state.typing.start_statistics(&config);
        telemetry::settings(&config, "statistics-trace-start").unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);
        let wait_for = |field: &str| {
            while telemetry::settings(&config, "statistics-read").unwrap()[field] != true {
                assert!(Instant::now() < deadline, "worker did not publish {field}");
                thread::sleep(Duration::from_millis(15));
            }
        };
        wait_for("diagnosticRecording");

        let now = Instant::now();
        let focus = (10, 1);
        let confirmed = Target::Confirmed(focus);
        let unverified = Target::Unverified {
            focus,
            until: now + FOCUS_GRACE,
            reason: "ax_focused_window_unavailable",
        };
        for target in [
            confirmed,
            unverified,
            unverified,
            confirmed,
            unverified,
            Target::Unavailable("foreground_app_unavailable"),
        ] {
            state.observe_target(target, None, now);
        }
        telemetry::settings(&config, "statistics-trace-stop").unwrap();
        wait_for("diagnosticReady");
        let report = serde_json::to_value(telemetry::diagnostic_report(&config).unwrap()).unwrap();
        let statuses: Vec<_> = report["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|event| event["kind"] == "adapter")
            .map(|event| event["status"].as_str().unwrap())
            .collect();
        assert_eq!(
            statuses,
            [
                "focus_confirmed",
                "focus_hold_started",
                "ax_focused_window_unavailable",
                "focus_hold_resumed",
                "focus_hold_started",
                "ax_focused_window_unavailable",
                "focus_hold_cancelled",
                "foreground_app_unavailable",
            ]
        );
        drop(state);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn switching_event_target_cancels_pending_press_and_drains_release() {
        let settings = Settings::parse("ime=always\nprofile=shingeta").unwrap();
        let planes = settings.selection.read(None).unwrap().compile().unwrap();
        let mut state = Runtime::new(settings, planes);
        state.observe_target(Target::Confirmed((10, 1)), None, Instant::now());
        assert!(state.keyboard(0x00, 0, false, false, 10));
        assert!(state.out.is_empty());
        assert!(state.keyboard(0x00, 0, true, false, 11));
        assert!(state.out.is_empty());
        assert!(!state.keyboard(0x00, 0, false, true, 11));
        assert!(!state.context.enabled);
    }
}
