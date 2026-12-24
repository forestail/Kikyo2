use std::collections::{BTreeMap, BTreeSet};

use kikyo_core::legacy::{Cell, KeySpec, KeyStroke, Modifiers, SequentialShifts, ThumbMode};
use kikyo_core::{Context, Engine, Input, Key, Layout, Time, Timing};

use crate::diagnostic::Event;
use crate::profile::{Planes, Thumb};
use std::sync::Arc;

struct HeldThumb {
    slot: usize,
    used: bool,
    repeated: bool,
}

/// Shared recognition and held-plane routing. The platform owns event timing,
/// focus and injection, while this state owns all captured thumb releases.
pub(crate) struct Typing {
    name: std::sync::Arc<str>,
    recorder: Option<crate::telemetry::Recorder>,
    diagnostic_planes: Arc<Planes>,
    diagnostic_session: u64,
    diagnostic_started: bool,
    diagnostic_skipped: u64,
    commits: Option<Vec<crate::telemetry::Commit>>,
    engine: Engine<Cell>,
    timing: Timing,
    base: Option<Layout<Cell>>,
    thumbs: Vec<Thumb>,
    held: Vec<HeldThumb>,
    prefix_down: Option<usize>,
    prefix_table: Option<usize>,
    captured: BTreeSet<Key>,
    repeat_assigned: bool,
    repeat_unassigned: bool,
    character_keys: BTreeSet<Key>,
    pinky_shifts: BTreeSet<Key>,
    ime_keys: BTreeMap<Key, KeySpec>,
    sequential: SequentialShifts,
    sequential_context: Context,
    sequential_plane: Option<usize>,
    replaceable: Option<char>,
}

impl Typing {
    pub fn new(planes: Planes, context: Context) -> Self {
        let pinky_shifts = planes.pinky_shifts.iter().map(|thumb| thumb.key).collect();
        Self {
            diagnostic_planes: Arc::new(planes.clone()),
            diagnostic_session: 0,
            diagnostic_started: false,
            diagnostic_skipped: 0,
            name: planes.name,
            recorder: None,
            commits: None,
            engine: Engine::new(planes.base, planes.timing, context),
            timing: planes.timing,
            base: None,
            thumbs: planes
                .thumbs
                .into_iter()
                .chain(planes.pinky_shifts)
                .collect(),
            held: Vec::new(),
            prefix_down: None,
            prefix_table: None,
            captured: BTreeSet::new(),
            repeat_assigned: planes.repeat_assigned,
            repeat_unassigned: planes.repeat_unassigned,
            character_keys: planes.character_keys,
            pinky_shifts,
            ime_keys: planes.ime_keys,
            sequential: planes.sequential,
            sequential_context: context,
            sequential_plane: None,
            replaceable: None,
        }
    }

    pub fn next_deadline(&self) -> Option<Time> {
        self.engine.next_deadline()
    }

    #[cfg(target_os = "windows")]
    pub fn has_pending_presses(&self) -> bool {
        self.engine.has_pending_presses()
    }

    pub fn replace(&mut self, planes: Planes) {
        self.diagnostic_planes = Arc::new(planes.clone());
        self.record_change(|| Event::Replace {
            planes: self.diagnostic_planes.clone(),
        });
        self.name = planes.name;
        self.ime_keys = planes.ime_keys;
        self.sequential = planes.sequential;
        self.cancel_sequential();
        self.clear_prefix();
        self.engine.replace_layout(planes.base, planes.timing);
        self.timing = planes.timing;
        self.base = None;
        self.thumbs = planes.thumbs;
        self.pinky_shifts = planes.pinky_shifts.iter().map(|thumb| thumb.key).collect();
        self.thumbs.extend(planes.pinky_shifts);
        self.held.clear();
        self.repeat_assigned = planes.repeat_assigned;
        self.repeat_unassigned = planes.repeat_unassigned;
        self.character_keys = planes.character_keys;
    }

    pub fn is_ime_key(&self, key: Key) -> bool {
        self.ime_keys.contains_key(&key)
    }

    pub fn is_pinky_shift(&self, key: Key) -> bool {
        self.pinky_shifts.contains(&key)
    }

    #[cfg(target_os = "windows")]
    pub fn has_pinky_shift(&self) -> bool {
        !self.pinky_shifts.is_empty()
    }

    pub fn cancel_layers(&mut self) {
        self.record_change(|| Event::CancelLayers);
        self.clear_layers();
    }

    fn clear_layers(&mut self) {
        self.cancel_sequential();
        self.clear_prefix();
        if let Some(last) = self.held.last() {
            self.switch(Some(last.slot), None);
            self.held.clear();
        }
    }

    pub fn has_sequential_shifts(&self) -> bool {
        !self.sequential.prefixes.is_empty() || !self.sequential.postfix.is_empty()
    }

    #[cfg(windows)]
    pub fn disable_postfix(&mut self) {
        self.replaceable = None;
        self.sequential.postfix.clear();
        self.sequential.kana.clear();
        let recorded = &mut Arc::make_mut(&mut self.diagnostic_planes).sequential;
        recorded.postfix.clear();
        recorded.kana.clear();
    }

    fn cancel_sequential(&mut self) {
        self.sequential_plane = None;
        self.replaceable = None;
    }

    fn remember_kana(&mut self, strokes: &[KeyStroke]) {
        self.replaceable = self
            .sequential
            .kana
            .iter()
            .find_map(|(&kana, sequence)| (sequence == strokes).then_some(kana))
            .filter(|kana| {
                self.sequential
                    .postfix
                    .values()
                    .any(|table| table.contains_key(kana))
            });
    }

    fn route_sequential(
        &mut self,
        key: Key,
        at: Time,
        context: Context,
        output: &mut impl FnMut(&[KeyStroke]),
    ) -> bool {
        let active = self.sequential_plane.take();
        let path = active.map_or(&[][..], |index| {
            self.sequential.prefixes[index].path.as_slice()
        });
        let child = self.sequential.prefixes.iter().position(|plane| {
            plane
                .path
                .split_last()
                .is_some_and(|(last, parent)| *last == key && parent == path)
        });
        let cell = active
            .and_then(|index| self.sequential.prefixes[index].cells.get(&key))
            .cloned();
        let fallback = (active.is_some() && child.is_none() && cell.is_none())
            .then(|| {
                self.sequential
                    .prefixes
                    .iter()
                    .position(|plane| plane.path == [key])
            })
            .flatten();
        if let Some(index) = child.or(fallback) {
            self.recognize(at, context, Input::Boundary, output);
            self.replaceable = None;
            self.sequential_plane = Some(index);
        } else if let Some(cell) = cell {
            self.replaceable = None;
            if let Cell::Sequence(strokes) = cell {
                self.remember_kana(&strokes);
                output(&strokes);
            }
        } else if self.sequential.postfix.contains_key(&key) {
            self.recognize(at, context, Input::Boundary, output);
            let from = self.replaceable.take();
            if let Some(to) = from.and_then(|from| self.sequential.postfix[&key].get(&from)) {
                let mut strokes = vec![KeyStroke {
                    key: KeySpec::VirtualKey(0x08),
                    mods: Modifiers::default(),
                }];
                strokes.extend_from_slice(&self.sequential.kana[to]);
                self.remember_kana(&strokes[1..]);
                output(&strokes);
            }
        } else {
            return false;
        }
        self.captured.insert(key);
        true
    }

    fn clear_prefix(&mut self) {
        self.prefix_down = None;
        if let Some(slot) = self.prefix_table.take() {
            self.thumbs[slot].plane = self.engine.take_one_shot();
        }
    }

    pub fn reset_physical_state(&mut self) {
        self.record_change(|| Event::ResetPhysicalState);
        self.clear_layers();
        self.engine.reset_physical_state();
        self.captured.clear();
    }

    fn record_change(&self, event: impl FnOnce() -> Event) {
        if let Some(recorder) = &self.recorder
            && let Some(ticket) = recorder.trace_ticket()
        {
            recorder.report(&ticket, event());
        }
    }

    pub fn adapter(
        &self,
        at: Time,
        context: Context,
        status: &'static str,
        requested: usize,
        accepted: usize,
    ) {
        self.record_change(|| Event::Adapter {
            at,
            generation: context.generation,
            status: status.into(),
            requested,
            accepted,
            os_error: None,
            windows_input: None,
        });
    }

    pub fn delivery_ticket(&self) -> Option<crate::telemetry::TraceTicket> {
        self.recorder.as_ref()?.trace_ticket()
    }

    pub fn record_delivery(&self, ticket: &crate::telemetry::TraceTicket, event: Event) {
        if let Some(recorder) = &self.recorder {
            recorder.report(ticket, event);
        }
    }

    pub fn hook(&self, at: Time, context: Context, input: Input, captured: bool) {
        self.record_change(|| Event::Hook {
            at,
            context,
            input,
            captured,
        });
    }

    pub fn replay_step(
        &mut self,
        at: Time,
        context: Context,
        input: Input,
        ime_keys_enabled: bool,
    ) -> (
        bool,
        Vec<KeyStroke>,
        Vec<crate::telemetry::Commit>,
        kikyo_core::Diagnostics,
    ) {
        let mut strokes = Vec::new();
        self.commits = Some(Vec::new());
        self.engine.start_diagnostics();
        let captured = self.process(at, context, input, ime_keys_enabled, |output| {
            strokes.extend_from_slice(output);
        });
        (
            captured,
            strokes,
            self.commits.take().unwrap_or_default(),
            self.engine.finish_diagnostics(),
        )
    }

    pub fn suppress_unassigned_repeat(&self, input: Input, context: Context) -> bool {
        context.enabled
            && !self.repeat_unassigned
            && matches!(input, Input::Repeat(key) if self.character_keys.contains(&key))
    }

    pub fn start_statistics(&mut self, path: &std::path::Path) {
        match crate::telemetry::Recorder::start(path) {
            Ok(recorder) => self.recorder = Some(recorder),
            Err(error) => eprintln!("Kikyo2 statistics: {error}"),
        }
    }

    pub fn step(
        &mut self,
        at: Time,
        context: Context,
        input: Input,
        ime_keys_enabled: bool,
        mut output: impl FnMut(&[KeyStroke]),
    ) -> bool {
        let flags = self
            .recorder
            .as_ref()
            .map_or(0, |recorder| recorder.flags());
        if flags == 0 {
            return self.process(at, context, input, ime_keys_enabled, output);
        }
        let ticket = self
            .recorder
            .as_ref()
            .and_then(|recorder| recorder.trace_ticket());
        if flags & crate::telemetry::TRACE != 0 || ticket.is_some() {
            self.commits = Some(Vec::new());
            self.engine.start_diagnostics();
        }
        if let Some(ticket) = &ticket {
            if self.diagnostic_session != ticket.session {
                self.diagnostic_session = ticket.session;
                self.diagnostic_started = false;
                self.diagnostic_skipped = 0;
            }
            if !self.diagnostic_started {
                if self.engine.is_idle()
                    && self.captured.is_empty()
                    && self.held.is_empty()
                    && self.prefix_down.is_none()
                    && self.prefix_table.is_none()
                    && self.sequential_plane.is_none()
                    && self.replaceable.is_none()
                {
                    self.recorder.as_ref().unwrap().report(
                        ticket,
                        Event::Start {
                            planes: self.diagnostic_planes.clone(),
                            skipped_steps: self.diagnostic_skipped,
                        },
                    );
                    self.diagnostic_started = true;
                } else if input != Input::Clock {
                    self.diagnostic_skipped += 1;
                }
            }
        }
        let record_step = ticket.is_some()
            && self.diagnostic_started
            && (input != Input::Clock || !self.engine.is_idle());
        let mut planned = Vec::new();
        let mut count = 0;
        let mut efficiency_count = 0;
        let captured = self.process(at, context, input, ime_keys_enabled, |strokes| {
            if record_step {
                planned.extend_from_slice(strokes);
            }
            count += strokes
                .iter()
                .map(|stroke| match &stroke.key {
                    KeySpec::DirectString(text) => text.chars().count(),
                    _ => 1,
                })
                .sum::<usize>();
            if flags & crate::telemetry::STATS != 0 {
                efficiency_count += strokes
                    .iter()
                    .map(|stroke| crate::telemetry::efficiency_output(&stroke.key))
                    .sum::<usize>();
            }
            output(strokes);
        });
        if let Some(recorder) = &self.recorder {
            let commits = self.commits.take().unwrap_or_default();
            let diagnostics = self.engine.finish_diagnostics();
            if let Some(ticket) = &ticket
                && record_step
            {
                recorder.report(
                    ticket,
                    Event::Step {
                        at,
                        context,
                        input,
                        ime_keys_enabled,
                        captured,
                        strokes: planned,
                        commits: commits.clone(),
                        candidates: diagnostics.clone(),
                    },
                );
            }
            recorder.record(
                &self.name,
                at,
                input,
                context,
                (captured, count, efficiency_count, commits, diagnostics),
                flags,
            );
        }
        captured
    }

    fn process(
        &mut self,
        at: Time,
        context: Context,
        input: Input,
        ime_keys_enabled: bool,
        mut output: impl FnMut(&[KeyStroke]),
    ) -> bool {
        if context != self.sequential_context {
            self.cancel_sequential();
            self.sequential_context = context;
        }
        if let Input::Down(key) = input {
            if self.captured.contains(&key) {
                return true;
            }
            self.prefix_down = None;
            if ime_keys_enabled && let Some(action) = self.ime_keys.get(&key).cloned() {
                self.recognize(at, context, Input::Boundary, &mut output);
                self.clear_prefix();
                self.cancel_sequential();
                self.held.iter_mut().for_each(|thumb| thumb.used = true);
                self.captured.insert(key);
                output(&[KeyStroke {
                    key: action,
                    mods: Modifiers::default(),
                }]);
                return true;
            }
            if context.enabled
                && let Some(slot) = self.thumbs.iter().position(|thumb| thumb.key == key)
            {
                self.cancel_sequential();
                self.captured.insert(key);
                if self.thumbs[slot].mode == ThumbMode::Prefix {
                    self.held.iter_mut().for_each(|thumb| thumb.used = true);
                    if self.held.is_empty() {
                        self.prefix_down = Some(slot);
                    }
                    return true;
                }
                self.recognize(at, context, Input::Boundary, &mut output);
                self.clear_prefix();
                let previous = self.held.last().map(|thumb| thumb.slot);
                self.held.iter_mut().for_each(|thumb| thumb.used = true);
                self.switch(previous, Some(slot));
                self.held.push(HeldThumb {
                    slot,
                    used: previous.is_some(),
                    repeated: false,
                });
                return true;
            }
            if context.enabled
                && self.has_sequential_shifts()
                && self.held.is_empty()
                && self.prefix_table.is_none()
                && self.route_sequential(key, at, context, &mut output)
            {
                return true;
            }
            self.held.iter_mut().for_each(|thumb| thumb.used = true);
        }
        if let Input::Repeat(key) = input
            && self.captured.contains(&key)
        {
            if let Some(held) = self.held.last_mut()
                && let thumb = &self.thumbs[held.slot]
                && thumb.key == key
                && thumb.repeat
                && !held.used
            {
                held.repeated = true;
                emit_tap(thumb.tap, &mut output);
            }
            return true;
        }
        if let Input::Up(key) = input
            && self.captured.remove(&key)
        {
            if let Some(slot) = self
                .prefix_down
                .filter(|&slot| self.thumbs[slot].key == key)
            {
                self.recognize(at, context, Input::Boundary, &mut output);
                self.clear_prefix();
                if let Some(plane) = self.thumbs[slot].plane.take() {
                    self.engine.arm_one_shot(plane);
                    self.prefix_table = Some(slot);
                }
                return true;
            }
            if let Some(index) = self
                .held
                .iter()
                .position(|held| self.thumbs[held.slot].key == key)
            {
                let held = self.held.remove(index);
                if index == self.held.len() {
                    self.recognize(at, context, Input::Boundary, &mut output);
                    self.switch(
                        Some(held.slot),
                        self.held.last().map(|previous| previous.slot),
                    );
                }
                if !held.used && !held.repeated {
                    emit_tap(self.thumbs[held.slot].tap, &mut output);
                }
            }
            return true;
        }
        let captured = self.recognize(at, context, input, &mut output)
            || self.suppress_unassigned_repeat(input, context);
        if !captured && matches!(input, Input::Down(_) | Input::Repeat(_) | Input::Boundary) {
            self.cancel_sequential();
        }
        captured
    }

    fn switch(&mut self, from: Option<usize>, to: Option<usize>) {
        let plane = to.map_or(&mut self.base, |slot| &mut self.thumbs[slot].plane);
        let layout = plane
            .take()
            .expect("inactive plane must have its compiled table");
        let outgoing = self.engine.swap_layout(layout, self.timing);
        *from.map_or(&mut self.base, |slot| &mut self.thumbs[slot].plane) = Some(outgoing);
    }

    fn recognize(
        &mut self,
        at: Time,
        context: Context,
        input: Input,
        output: &mut impl FnMut(&[KeyStroke]),
    ) -> bool {
        let step = self
            .engine
            .step(at, context, input)
            .expect("monotonic input clock");
        for decision in step.decisions {
            let definition = self.engine.definition(decision.definition);
            if let Some(commits) = &mut self.commits {
                commits.push(crate::telemetry::Commit {
                    at: decision.at,
                    keys: definition.keys.iter().map(|key| key.0).collect(),
                    repeat: decision.repeat,
                });
            }
            if (!decision.repeat || self.repeat_assigned || definition.repeat_on_hold)
                && let Cell::Sequence(strokes) = &definition.action
            {
                if self.sequential.postfix.is_empty() {
                    output(strokes);
                } else {
                    let strokes = strokes.clone();
                    self.remember_kana(&strokes);
                    output(&strokes);
                }
            } else if matches!(definition.action, Cell::Suppress) {
                self.replaceable = None;
            }
        }
        step.intercept
    }
}

fn emit_tap(key: Option<Key>, output: &mut impl FnMut(&[KeyStroke])) {
    if let Some(Key(value)) = key {
        output(&[KeyStroke {
            key: KeySpec::Scancode(value & 0x7fff, value & 0x8000 != 0),
            mods: Modifiers::default(),
        }]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Snapshot;
    use kikyo_core::legacy::physical_key;

    const ACTIVE: Context = Context {
        generation: 0,
        enabled: true,
    };
    const SPACE: Key = physical_key(0x39, false);
    const CONVERT: Key = physical_key(0x79, false);
    const ONE: Key = physical_key(0x02, false);
    const TWO: Key = physical_key(0x03, false);
    const RETURN: Key = physical_key(0x1c, false);
    const TABLE: &str =
        "[ローマ字シフト無し]\na\n[ローマ字左親指シフト]\nb\n[ローマ字右親指シフト]\nc\n";
    const LEFT: &str = "thumb.left.key=space\nthumb.left.mode=held\nthumb.left.tap=native\nthumb.left.repeat=true\n";
    const RIGHT: &str = "thumb.right.key=henkan\nthumb.right.mode=held\n";

    fn compile(options: &str) -> Result<Planes, String> {
        Snapshot::File {
            path: "test.kky".into(),
            bytes: format!("{TABLE}[桔梗設定]\n{options}").into_bytes(),
        }
        .compile()
    }

    fn send(typing: &mut Typing, context: Context, at: Time, input: Input) -> (bool, Vec<KeySpec>) {
        let mut output = Vec::new();
        let intercept = typing.step(at, context, input, context.enabled, |strokes| {
            output.extend(strokes.iter().map(|stroke| stroke.key.clone()));
        });
        (intercept, output)
    }

    #[test]
    fn shingetsu_prefix_and_postfix_follow_the_active_plane() {
        let (selection, _) = crate::profile::Selection::settings("profile=shingetsu").unwrap();
        let planes = selection.read(None).unwrap().compile().unwrap();
        let mut typing = Typing::new(planes.clone(), ACTIVE);
        let map = kikyo_core::legacy::new_us_101();
        let run = |typing: &mut Typing, steps: &[(&str, bool)], expected: &[KeySpec]| {
            let mut actual = Vec::new();
            for (at, &(name, down)) in steps.iter().enumerate() {
                let key = map.key_named(name).unwrap();
                let input = if down {
                    Input::Down(key)
                } else {
                    Input::Up(key)
                };
                let (captured, strokes) = send(typing, ACTIVE, at as Time, input);
                assert!(captured, "{input:?}");
                actual.extend(strokes);
            }
            assert_eq!(actual, expected);
        };
        let letters = |text: &str| text.chars().map(KeySpec::Char).collect::<Vec<_>>();
        run(
            &mut typing,
            &[
                ("k", true),
                ("l", true),
                ("q", true),
                ("q", false),
                ("l", false),
                ("k", false),
            ],
            &letters("pilyo"),
        );
        let mut typing = Typing::new(planes.clone(), ACTIVE);
        run(
            &mut typing,
            &[("d", true), ("l", true), ("l", false), ("d", false)],
            &letters("wa"),
        );
        let mut typing = Typing::new(planes.clone(), ACTIVE);
        let mut expected = letters("ha");
        for text in ["ba", "pa"] {
            expected.push(KeySpec::VirtualKey(8));
            expected.extend(letters(text));
        }
        run(
            &mut typing,
            &[
                ("a", true),
                ("a", false),
                ("l", true),
                ("l", false),
                ("l", true),
                ("l", false),
                ("l", true),
                ("l", false),
            ],
            &expected,
        );

        let a = map.key_named("a").unwrap();
        let l = map.key_named("l").unwrap();
        let mut typing = Typing::new(planes.clone(), ACTIVE);
        assert_eq!(
            send(&mut typing, ACTIVE, 0, Input::Down(a)).1,
            letters("ha")
        );
        send(&mut typing, ACTIVE, 1, Input::Up(a));
        assert_eq!(
            send(&mut typing, ACTIVE, 2, Input::Down(l)).1,
            [
                KeySpec::VirtualKey(8),
                KeySpec::Char('b'),
                KeySpec::Char('a')
            ]
        );
        assert_eq!(
            send(&mut typing, ACTIVE, 3, Input::Repeat(l)),
            (true, vec![])
        );
        send(&mut typing, ACTIVE, 4, Input::Up(l));
        typing.cancel_layers();
        assert_eq!(send(&mut typing, ACTIVE, 5, Input::Down(l)), (true, vec![]));

        for boundary in [Input::Down(RETURN), Input::Boundary] {
            let mut typing = Typing::new(planes.clone(), ACTIVE);
            send(&mut typing, ACTIVE, 0, Input::Down(a));
            send(&mut typing, ACTIVE, 1, Input::Up(a));
            send(&mut typing, ACTIVE, 2, boundary);
            assert_eq!(send(&mut typing, ACTIVE, 3, Input::Down(l)), (true, vec![]));
        }
    }

    #[test]
    fn sequential_headers_reject_ambiguous_definitions() {
        for (definition, message) in [
            ("{k}{l}\nあ", "missing parent"),
            ("{a}\nあ", "conflicts with a base"),
            ("{k}\nあ\n{k}\nう", "duplicate prefix"),
            ("[後置シフト]\nは,ば", "missing postfix"),
            (
                "[後置シフト]\n{l}\nは,ば\nは,ぱ",
                "duplicate postfix source",
            ),
            ("[後置シフト]\n{a}\nは,ば", "conflicting postfix"),
        ] {
            let error = Snapshot::File {
                path: "shift.kky".into(),
                bytes: format!("[ローマ字シフト無し]\n,\n,\nは\n{definition}\n").into_bytes(),
            }
            .compile()
            .err()
            .expect("invalid shift definition");
            assert!(error.contains(message), "{error}");
        }
    }

    #[test]
    fn function_keys_switch_ime_once_even_when_conversion_is_off() {
        let nonconvert = physical_key(0x7b, false);
        let planes = Snapshot::File {
            path: "test.kky".into(),
            bytes: format!("[機能キー]\n無変換,英\n変換,日\n{TABLE}").into_bytes(),
        }
        .compile()
        .unwrap();
        let ime_off = Context {
            enabled: false,
            ..ACTIVE
        };
        let mut typing = Typing::new(planes, ime_off);
        let mut at = 0;
        let mut press = |typing: &mut Typing, context, enabled, input| {
            at += 1;
            let mut keys = Vec::new();
            let captured = typing.step(at, context, input, enabled, |strokes| {
                keys.extend(strokes.iter().map(|stroke| stroke.key.clone()));
            });
            (captured, keys)
        };

        assert_eq!(
            press(&mut typing, ime_off, false, Input::Down(CONVERT)),
            (false, vec![])
        );
        assert_eq!(
            press(&mut typing, ime_off, true, Input::Up(CONVERT)),
            (false, vec![])
        );
        assert_eq!(
            press(&mut typing, ime_off, true, Input::Down(CONVERT)),
            (true, vec![KeySpec::ImeOn])
        );
        assert_eq!(
            press(&mut typing, ACTIVE, true, Input::Repeat(CONVERT)),
            (true, vec![])
        );
        assert_eq!(
            press(&mut typing, ACTIVE, true, Input::Up(CONVERT)),
            (true, vec![])
        );
        assert_eq!(
            press(&mut typing, ACTIVE, true, Input::Down(nonconvert)),
            (true, vec![KeySpec::ImeOff])
        );

        typing.replace(compile("").unwrap());
        assert_eq!(
            press(&mut typing, ime_off, false, Input::Repeat(nonconvert)),
            (true, vec![])
        );
        assert_eq!(
            press(&mut typing, ime_off, false, Input::Up(nonconvert)),
            (true, vec![])
        );
        assert_eq!(
            press(&mut typing, ime_off, true, Input::Down(nonconvert)),
            (false, vec![])
        );
    }

    #[test]
    fn shingeta_pinky_shift_emits_uppercase_ime_keystrokes() {
        let a = physical_key(0x1e, false);
        for scan in [0x2a, 0x36] {
            let shift = physical_key(scan, false);
            let planes = Snapshot::File {
                path: "新下駄配列.kky".into(),
                bytes: include_bytes!("../../../layout/新下駄配列.kky").to_vec(),
            }
            .compile()
            .unwrap();
            let mut typing = Typing::new(planes, ACTIVE);
            let mut output = Vec::new();
            for (at, input) in [
                (0, Input::Down(shift)),
                (500_000, Input::Down(a)),
                (520_000, Input::Up(a)),
                (530_000, Input::Down(a)),
                (550_000, Input::Up(a)),
                (560_000, Input::Up(shift)),
            ] {
                typing.step(at, ACTIVE, input, true, |strokes| {
                    output.extend_from_slice(strokes)
                });
            }
            assert_eq!(
                output.iter().map(|stroke| &stroke.key).collect::<Vec<_>>(),
                [&KeySpec::Char('A'), &KeySpec::Char('A')]
            );
            assert_eq!(send(&mut typing, ACTIVE, 570_000, Input::Down(a)).1, vec![]);
            assert_eq!(
                send(&mut typing, ACTIVE, 580_000, Input::Up(a)).1,
                vec![KeySpec::Char('n'), KeySpec::Char('o')]
            );
        }
    }

    #[test]
    fn held_thumb_planes_select_latest_and_return_to_previous() {
        let mut typing = Typing::new(compile(&format!("{LEFT}{RIGHT}")).unwrap(), ACTIVE);
        let keys = [
            (0, Input::Down(SPACE), None),
            (100_000, Input::Down(ONE), Some('b')),
            (110_000, Input::Up(ONE), None),
            (120_000, Input::Down(CONVERT), None),
            (130_000, Input::Down(ONE), Some('c')),
            (140_000, Input::Up(ONE), None),
            (150_000, Input::Up(CONVERT), None),
            (160_000, Input::Down(ONE), Some('b')),
            (170_000, Input::Up(ONE), None),
            (180_000, Input::Up(SPACE), None),
            (190_000, Input::Down(ONE), Some('a')),
        ];
        for (at, event, expected) in keys {
            let (intercept, output) = send(&mut typing, ACTIVE, at, event);
            assert!(intercept);
            assert_eq!(
                output,
                expected.map(KeySpec::Char).into_iter().collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn thumb_tap_repeat_and_release_across_profile_switch() {
        let mut typing = Typing::new(compile(LEFT).unwrap(), ACTIVE);
        let tap = vec![KeySpec::Scancode(0x39, false)];
        assert_eq!(
            send(&mut typing, ACTIVE, 0, Input::Down(SPACE)),
            (true, vec![])
        );
        assert_eq!(
            send(&mut typing, ACTIVE, 1, Input::Up(SPACE)),
            (true, tap.clone())
        );
        send(&mut typing, ACTIVE, 2, Input::Down(SPACE));
        assert_eq!(
            send(&mut typing, ACTIVE, 500_000, Input::Repeat(SPACE)),
            (true, tap)
        );
        assert_eq!(
            send(&mut typing, ACTIVE, 501_000, Input::Up(SPACE)),
            (true, vec![])
        );

        send(&mut typing, ACTIVE, 502_000, Input::Down(SPACE));
        typing.replace(compile("").unwrap());
        let next = Context {
            generation: 1,
            ..ACTIVE
        };
        assert_eq!(
            send(&mut typing, next, 503_000, Input::Repeat(SPACE)),
            (true, vec![])
        );
        assert_eq!(
            send(&mut typing, next, 504_000, Input::Up(SPACE)),
            (true, vec![])
        );
        assert_eq!(
            send(&mut typing, next, 505_000, Input::Down(SPACE)),
            (false, vec![])
        );
    }

    #[test]
    fn repeat_policy_preserves_original_down_and_up_and_ignores_noncharacters() {
        let disabled = "character.repeat_assigned=false\ncharacter.repeat_unassigned=false\n";
        let mut typing = Typing::new(compile(disabled).unwrap(), ACTIVE);
        assert_eq!(
            send(&mut typing, ACTIVE, 0, Input::Down(ONE)),
            (true, vec![KeySpec::Char('a')])
        );
        assert_eq!(
            send(&mut typing, ACTIVE, 1, Input::Repeat(ONE)),
            (true, vec![])
        );
        assert_eq!(send(&mut typing, ACTIVE, 2, Input::Up(ONE)), (true, vec![]));
        assert_eq!(
            send(&mut typing, ACTIVE, 3, Input::Down(TWO)),
            (false, vec![])
        );
        assert_eq!(
            send(&mut typing, ACTIVE, 4, Input::Repeat(TWO)),
            (true, vec![])
        );
        assert_eq!(
            send(&mut typing, ACTIVE, 5, Input::Up(TWO)),
            (false, vec![])
        );
        assert_eq!(
            send(&mut typing, ACTIVE, 6, Input::Repeat(RETURN)),
            (false, vec![])
        );
        typing.replace(compile("").unwrap());
        let next = Context {
            generation: 1,
            ..ACTIVE
        };
        send(&mut typing, next, 7, Input::Down(ONE));
        assert_eq!(
            send(&mut typing, next, 8, Input::Repeat(ONE)),
            (true, vec![KeySpec::Char('a')])
        );
        assert_eq!(
            send(&mut typing, next, 9, Input::Repeat(TWO)),
            (false, vec![])
        );
    }

    #[test]
    fn thumb_settings_validate_modes_and_targets() {
        for (options, fragment) in [
            (
                LEFT.replace("mode=held", "mode=unknown"),
                "continuous, chord, prefix or legacy held",
            ),
            (LEFT.replace("mode=held", "mode=prefix"), "does not support"),
            (
                LEFT.replace("key=space", "key=missing"),
                "unsupported thumb key",
            ),
            (LEFT.replace("tap=native", "tap=none"), "requires a tap"),
            (
                format!("{LEFT}{}", RIGHT.replace("key=henkan", "key=space")),
                "already uses",
            ),
            (LEFT.replace("thumb.left", "thumb.ext1"), "拡張親指シフト1"),
        ] {
            assert!(
                matches!(compile(&options), Err(error) if error.contains(fragment) && error.starts_with("test.kky: "))
            );
        }
        assert!(compile("thumb.left.key=none").unwrap().thumbs.is_empty());
    }

    const PREFIX: &str = "thumb.left.key=space\nthumb.left.mode=prefix\n";

    #[test]
    fn prefix_skips_unassigned_key_and_consumes_only_one_match() {
        let mut typing = Typing::new(compile(PREFIX).unwrap(), ACTIVE);
        let mut event = |time, input| send(&mut typing, ACTIVE, time, input);
        assert_eq!(event(0, Input::Down(SPACE)), (true, vec![]));
        assert_eq!(event(1, Input::Repeat(SPACE)), (true, vec![]));
        assert_eq!(event(2, Input::Up(SPACE)), (true, vec![]));
        assert_eq!(event(3, Input::Down(TWO)), (false, vec![]));
        assert_eq!(event(4, Input::Up(TWO)), (false, vec![]));
        assert_eq!(event(5, Input::Down(ONE)), (true, vec![KeySpec::Char('b')]));
        assert_eq!(event(6, Input::Repeat(ONE)), (true, vec![]));
        assert_eq!(event(7, Input::Up(ONE)), (true, vec![]));
        assert_eq!(event(8, Input::Down(ONE)), (true, vec![KeySpec::Char('a')]));
    }

    #[test]
    fn prefix_can_commit_a_chord_or_explicit_suppression() {
        let table = "[ローマ字シフト無し]\na,b,c,d\n[ローマ字左親指シフト]\nx,,\"\"\n<1>\n,y\n";
        let snapshot = Snapshot::File {
            path: "prefix.kky".into(),
            bytes: format!("{table}[桔梗設定]\n{PREFIX}{FIXED}").into_bytes(),
        };
        let three = physical_key(0x04, false);
        let four = physical_key(0x05, false);
        let mut typing = Typing::new(snapshot.compile().unwrap(), ACTIVE);
        for (ms, input, result) in [
            (0, Input::Down(SPACE), (true, vec![])),
            (1, Input::Up(SPACE), (true, vec![])),
            (2, Input::Down(four), (true, vec![KeySpec::Char('d')])),
            (3, Input::Up(four), (true, vec![])),
            (4, Input::Down(ONE), (true, vec![])),
            (5, Input::Down(TWO), (true, vec![])),
            (10, Input::Clock, (false, vec![KeySpec::Char('y')])),
            (11, Input::Up(ONE), (true, vec![])),
            (12, Input::Up(TWO), (true, vec![])),
            (13, Input::Down(SPACE), (true, vec![])),
            (14, Input::Up(SPACE), (true, vec![])),
            (15, Input::Down(three), (true, vec![])),
            (16, Input::Up(three), (true, vec![])),
            (17, Input::Down(three), (true, vec![KeySpec::Char('c')])),
        ] {
            assert_eq!(
                send(&mut typing, ACTIVE, ms * 1000, input),
                result,
                "at {ms} ms"
            );
        }
    }

    #[test]
    fn focus_and_profile_switch_cancel_prefix_and_its_pending_tap() {
        let mut typing = Typing::new(compile(PREFIX).unwrap(), ACTIVE);
        send(&mut typing, ACTIVE, 0, Input::Down(SPACE));
        typing.cancel_layers();
        let next = Context {
            generation: 1,
            ..ACTIVE
        };
        assert_eq!(send(&mut typing, next, 1, Input::Up(SPACE)), (true, vec![]));
        assert_eq!(
            send(&mut typing, next, 2, Input::Down(ONE)),
            (true, vec![KeySpec::Char('a')])
        );
        send(&mut typing, next, 3, Input::Up(ONE));
        send(&mut typing, next, 4, Input::Down(SPACE));
        send(&mut typing, next, 5, Input::Up(SPACE));
        typing.replace(compile(PREFIX).unwrap());
        let next = Context {
            generation: 2,
            ..ACTIVE
        };
        assert_eq!(
            send(&mut typing, next, 6, Input::Down(ONE)),
            (true, vec![KeySpec::Char('a')])
        );
    }

    #[test]
    fn prefix_is_not_reused_when_two_presses_resolve_in_one_step() {
        let table = "[ローマ字シフト無し]\na,b,c\n[ローマ字左親指シフト]\nx,z\n<1>\n,,y\n";
        let snapshot = Snapshot::File {
            path: "prefix.kky".into(),
            bytes: format!("{table}[桔梗設定]\n{PREFIX}").into_bytes(),
        };
        let mut typing = Typing::new(snapshot.compile().unwrap(), ACTIVE);
        send(&mut typing, ACTIVE, 0, Input::Down(SPACE));
        send(&mut typing, ACTIVE, 1_000, Input::Up(SPACE));
        assert!(
            send(&mut typing, ACTIVE, 2_000, Input::Down(ONE))
                .1
                .is_empty()
        );
        assert!(
            send(&mut typing, ACTIVE, 3_000, Input::Down(TWO))
                .1
                .is_empty()
        );
        assert_eq!(
            send(&mut typing, ACTIVE, 4_000, Input::Up(ONE)).1,
            vec![KeySpec::Char('x'), KeySpec::Char('b')],
        );
    }

    const CHORD: &str = "thumb.left.key=space\nthumb.left.mode=chord\nthumb.left.tap=native\n";
    const FIXED: &str = "timing.mode=fixed\ntiming.max_skew_ms=25\ntiming.min_overlap_ms=5\n";

    #[test]
    fn bundled_thumb_layouts_accept_both_press_orders() {
        let letter = physical_key(0x1e, false);
        for (name, bytes) in [
            (
                "NICOLA配列.kky",
                include_bytes!("../../../layout/NICOLA配列.kky").as_slice(),
            ),
            (
                "飛鳥かな配列.kky",
                include_bytes!("../../../layout/飛鳥かな配列.kky").as_slice(),
            ),
        ] {
            let snapshot = Snapshot::File {
                path: name.into(),
                bytes: bytes.to_vec(),
            };
            let report = snapshot.inspect().unwrap();
            for side in ["left", "right"] {
                assert_eq!(report["thumb"][side]["value"]["mode"], "continuous");
            }
            let planes = snapshot.compile().unwrap();
            let replay = |keys: &[(Time, Input)]| {
                let mut typing = Typing::new(planes.clone(), ACTIVE);
                keys.iter()
                    .flat_map(|&(at, input)| {
                        let (captured, output) = send(&mut typing, ACTIVE, at, input);
                        assert!(captured, "{name}: {input:?}");
                        output
                    })
                    .collect::<Vec<_>>()
            };
            let unshifted = replay(&[(0, Input::Down(letter)), (30_000, Input::Up(letter))]);
            for thumb in [physical_key(0x7b, false), CONVERT] {
                let ordered = replay(&[
                    (0, Input::Down(thumb)),
                    (8_000, Input::Down(letter)),
                    (30_000, Input::Up(letter)),
                    (35_000, Input::Up(thumb)),
                ]);
                let reversed = replay(&[
                    (0, Input::Down(letter)),
                    (8_000, Input::Down(thumb)),
                    (30_000, Input::Up(letter)),
                    (35_000, Input::Up(thumb)),
                ]);
                assert!(!ordered.is_empty(), "{name}: {thumb:?}");
                assert_ne!(ordered, unshifted, "{name}: {thumb:?}");
                assert_eq!(ordered, reversed, "{name}: {thumb:?}");

                let separate = replay(&[
                    (0, Input::Down(letter)),
                    (30_000, Input::Up(letter)),
                    (38_000, Input::Down(thumb)),
                    (65_000, Input::Up(thumb)),
                ]);
                let mut expected = unshifted.clone();
                expected.push(KeySpec::Scancode(thumb.0, false));
                assert_eq!(separate, expected, "{name}: {thumb:?}");
            }
        }
    }

    #[test]
    fn nicola_registration_uses_its_selected_thumb_mode() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../layout/NICOLA配列.kky");
        let letter = physical_key(0x1e, false);
        let replay = |mode, first, second| {
            let settings = format!(
                "active-layout=nicola\n[layout.nicola]\nlayout={path}\n\
                 override.timing.mode=lead\noverride.timing.lead_max_percent=50\n\
                 override.thumb.left.key=muhenkan\noverride.thumb.left.mode={mode}\n\
                 override.thumb.right.key=henkan\noverride.thumb.right.mode={mode}"
            );
            let (selection, _) = crate::profile::Selection::settings(&settings).unwrap();
            let mut typing = Typing::new(selection.read(None).unwrap().compile().unwrap(), ACTIVE);
            [
                (0, Input::Down(first)),
                (8_000, Input::Down(second)),
                (30_000, Input::Up(letter)),
                (
                    35_000,
                    Input::Up(if first == letter { second } else { first }),
                ),
            ]
            .into_iter()
            .flat_map(|(at, input)| {
                let (captured, output) = send(&mut typing, ACTIVE, at, input);
                assert!(captured);
                output
            })
            .collect::<Vec<_>>()
        };
        for thumb in [physical_key(0x7b, false), CONVERT] {
            let shifted = replay("held", thumb, letter);
            assert_ne!(replay("held", letter, thumb), shifted);
            assert_eq!(replay("chord", thumb, letter), shifted);
            assert_eq!(replay("chord", letter, thumb), shifted);
            assert_eq!(replay("continuous", thumb, letter), shifted);
            assert_eq!(replay("continuous", letter, thumb), shifted);
        }
    }

    #[test]
    fn continuous_thumb_finishes_the_first_chord_before_release_and_shifts_again() {
        let left = CHORD.replace("mode=chord", "mode=continuous");
        let right = RIGHT.replace("mode=held", "mode=continuous");
        for timing in [
            FIXED,
            "timing.mode=overlap\ntiming.overlap_min_percent=50\n",
            "timing.mode=lead\ntiming.lead_max_percent=50\n",
        ] {
            let planes = compile(&format!("{left}{right}{timing}")).unwrap();
            for (thumb, shifted) in [(SPACE, 'b'), (CONVERT, 'c')] {
                for (first, second) in [(ONE, thumb), (thumb, ONE)] {
                    let mut typing = Typing::new(planes.clone(), ACTIVE);
                    let shifted = vec![KeySpec::Char(shifted)];
                    assert_eq!(
                        send(&mut typing, ACTIVE, 0, Input::Down(first)),
                        (true, vec![])
                    );
                    assert_eq!(
                        send(&mut typing, ACTIVE, 8_000, Input::Down(second)),
                        (true, vec![])
                    );
                    assert_eq!(
                        send(&mut typing, ACTIVE, 30_000, Input::Up(ONE)),
                        (true, shifted.clone())
                    );
                    assert_eq!(
                        send(&mut typing, ACTIVE, 90_000, Input::Down(ONE)),
                        (true, vec![])
                    );
                    assert_eq!(
                        send(&mut typing, ACTIVE, 100_000, Input::Up(ONE)),
                        (true, shifted)
                    );
                    assert_eq!(
                        send(&mut typing, ACTIVE, 110_000, Input::Up(thumb)),
                        (true, vec![])
                    );
                    assert_eq!(
                        send(&mut typing, ACTIVE, 120_000, Input::Down(ONE)),
                        (true, vec![])
                    );
                    assert_eq!(
                        send(&mut typing, ACTIVE, 130_000, Input::Up(ONE)),
                        (true, vec![KeySpec::Char('a')])
                    );
                }
            }
        }
    }

    #[test]
    fn continuous_thumb_needs_enough_overlap_when_the_letter_releases_first() {
        let options = CHORD.replace("mode=chord", "mode=continuous");
        let planes = compile(&format!(
            "{options}timing.mode=overlap\ntiming.overlap_min_percent=50"
        ))
        .unwrap();
        let mut typing = Typing::new(planes, ACTIVE);
        for (at, input, expected) in [
            (0, Input::Down(ONE), vec![]),
            (26_000, Input::Down(SPACE), vec![]),
            (30_000, Input::Up(ONE), vec![KeySpec::Char('a')]),
            (
                60_000,
                Input::Up(SPACE),
                vec![KeySpec::Scancode(0x39, false)],
            ),
        ] {
            assert_eq!(send(&mut typing, ACTIVE, at, input), (true, expected));
        }
    }

    #[test]
    fn continuous_thumb_cannot_start_after_the_fixed_press_window() {
        let options = CHORD.replace("mode=chord", "mode=continuous");
        let planes = compile(&format!("{options}{FIXED}")).unwrap();
        for (first, second) in [(SPACE, ONE), (ONE, SPACE)] {
            let mut typing = Typing::new(planes.clone(), ACTIVE);
            let output: Vec<_> = [
                (0, Input::Down(first)),
                (26_000, Input::Down(second)),
                (60_000, Input::Up(ONE)),
                (70_000, Input::Up(SPACE)),
            ]
            .into_iter()
            .flat_map(|(at, input)| send(&mut typing, ACTIVE, at, input).1)
            .collect();
            assert_eq!(output, [KeySpec::Char('a'), KeySpec::Scancode(0x39, false)]);
        }
    }

    #[test]
    fn timed_thumb_uses_the_common_inclusive_window_and_is_consumed_once() {
        let mut typing = Typing::new(compile(&format!("{CHORD}{FIXED}")).unwrap(), ACTIVE);
        for (time, input, expected) in [
            (0, Input::Down(SPACE), vec![]),
            (25_000, Input::Down(ONE), vec![]),
            (30_000, Input::Clock, vec![KeySpec::Char('b')]),
            (31_000, Input::Up(ONE), vec![]),
            (35_000, Input::Down(ONE), vec![]),
            (40_000, Input::Up(ONE), vec![KeySpec::Char('a')]),
            (41_000, Input::Up(SPACE), vec![]),
        ] {
            assert_eq!(send(&mut typing, ACTIVE, time, input).1, expected);
        }
    }

    #[test]
    fn timed_thumb_tap_waits_for_release_without_blocking_later_letters() {
        let mut typing = Typing::new(compile(&format!("{CHORD}{FIXED}")).unwrap(), ACTIVE);
        for (time, input, expected) in [
            (0, Input::Down(SPACE), vec![]),
            (26_000, Input::Down(ONE), vec![]),
            (27_000, Input::Up(ONE), vec![KeySpec::Char('a')]),
            (50_000, Input::Repeat(SPACE), vec![]),
            (
                51_000,
                Input::Up(SPACE),
                vec![KeySpec::Scancode(0x39, false)],
            ),
            (60_000, Input::Down(SPACE), vec![]),
            (
                61_000,
                Input::Up(SPACE),
                vec![KeySpec::Scancode(0x39, false)],
            ),
        ] {
            assert_eq!(send(&mut typing, ACTIVE, time, input), (true, expected));
        }
    }

    #[test]
    fn timed_thumb_uses_the_selected_ratio_and_drops_tap_on_profile_change() {
        let ratio = "timing.mode=overlap\ntiming.overlap_min_percent=50\n";
        let mut typing = Typing::new(compile(&format!("{CHORD}{ratio}")).unwrap(), ACTIVE);
        for (time, input, expected) in [
            (0, Input::Down(ONE), vec![]),
            (15_000, Input::Down(SPACE), vec![]),
            (30_000, Input::Up(ONE), vec![]),
            (45_000, Input::Up(SPACE), vec![KeySpec::Char('b')]),
        ] {
            assert_eq!(send(&mut typing, ACTIVE, time, input).1, expected);
        }
        send(&mut typing, ACTIVE, 60_000, Input::Down(SPACE));
        typing.replace(compile("").unwrap());
        let next = Context {
            generation: 1,
            ..ACTIVE
        };
        assert_eq!(
            send(&mut typing, next, 61_000, Input::Up(SPACE)),
            (true, vec![])
        );
    }

    #[test]
    fn virtual_thumb_aliases_use_the_existing_held_and_prefix_paths() {
        let table = "[機能キー]\nF1,拡張1\n[ローマ字シフト無し]\na\n[拡張親指シフト1]\nb\n";
        let settings = "[桔梗設定]\nthumb.ext1.key=extended1\n";
        let f1 = physical_key(0x3b, false);
        for (mode, trigger_mode) in [("held", false), ("prefix", true), ("chord", false)] {
            let snapshot = Snapshot::File {
                path: "extended.kky".into(),
                bytes: format!("{table}{settings}{FIXED}thumb.ext1.mode={mode}").into_bytes(),
            };
            let mut typing = Typing::new(snapshot.compile().unwrap(), ACTIVE);
            assert!(send(&mut typing, ACTIVE, 0, Input::Down(f1)).0);
            if trigger_mode {
                assert_eq!(
                    send(&mut typing, ACTIVE, 1_000, Input::Up(f1)),
                    (true, vec![])
                );
            }
            let (_, mut output) = send(&mut typing, ACTIVE, 2_000, Input::Down(ONE));
            output.extend(send(&mut typing, ACTIVE, 7_000, Input::Clock).1);
            assert_eq!(output, vec![KeySpec::Char('b')], "{mode}");
        }
        let invalid = Snapshot::File {
            path: "extended.kky".into(),
            bytes: format!("{table}{settings}thumb.ext1.mode=held\nthumb.ext1.tap=native")
                .into_bytes(),
        };
        assert!(matches!(invalid.compile(), Err(error) if error.contains("cannot use tap=native")));
    }

    const THUMB_REPEAT: &str = "thumb.left.repeat=true\ncharacter.repeat_assigned=false\n";

    #[test]
    fn timed_thumb_repeats_without_extra_release_output_in_all_timing_modes() {
        for timing in [
            FIXED,
            "timing.mode=overlap\ntiming.overlap_min_percent=50\n",
            "timing.mode=lead\ntiming.lead_max_percent=50\n",
        ] {
            let planes = compile(&format!("{CHORD}{THUMB_REPEAT}{timing}")).unwrap();
            let mut typing = Typing::new(planes, ACTIVE);
            let tap = vec![KeySpec::Scancode(0x39, false)];
            for (at, input, expected) in [
                (0, Input::Down(SPACE), vec![]),
                (500_000, Input::Repeat(SPACE), tap.clone()),
                (530_000, Input::Repeat(SPACE), tap.clone()),
                (540_000, Input::Up(SPACE), vec![]),
                (550_000, Input::Down(SPACE), vec![]),
                (551_000, Input::Up(SPACE), tap),
            ] {
                assert_eq!(send(&mut typing, ACTIVE, at, input), (true, expected));
            }
        }
    }

    #[test]
    fn timed_thumb_repeat_preserves_a_chord_waiting_for_release() {
        let ratio = "timing.mode=overlap\ntiming.overlap_min_percent=50\n";
        let mut typing = Typing::new(
            compile(&format!("{CHORD}{THUMB_REPEAT}{ratio}")).unwrap(),
            ACTIVE,
        );
        for (at, input, expected) in [
            (0, Input::Down(SPACE), vec![]),
            (1_000, Input::Down(ONE), vec![]),
            (500_000, Input::Repeat(SPACE), vec![]),
            (501_000, Input::Up(ONE), vec![KeySpec::Char('b')]),
            (530_000, Input::Repeat(SPACE), vec![]),
            (540_000, Input::Up(SPACE), vec![]),
        ] {
            assert_eq!(send(&mut typing, ACTIVE, at, input), (true, expected));
        }
    }

    #[test]
    fn expired_timed_thumb_waits_for_other_pending_output_before_repeating() {
        let mut typing = Typing::new(
            compile(&format!("{CHORD}{THUMB_REPEAT}{FIXED}")).unwrap(),
            ACTIVE,
        );
        for (at, input, expected) in [
            (0, Input::Down(SPACE), vec![]),
            (490_000, Input::Down(ONE), vec![]),
            (500_000, Input::Repeat(SPACE), vec![]),
            (510_000, Input::Up(ONE), vec![KeySpec::Char('a')]),
            (
                530_000,
                Input::Repeat(SPACE),
                vec![KeySpec::Scancode(0x39, false)],
            ),
            (540_000, Input::Up(SPACE), vec![]),
        ] {
            assert_eq!(send(&mut typing, ACTIVE, at, input), (true, expected));
        }
    }
}
