//! Platform-independent recognition. Time is monotonic microseconds.

pub mod legacy;
mod timing;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use timing::Status;
pub use timing::Timing;

pub type Time = u64;
pub type PressId = u64;

/// Normalized physical position. The platform adapter assigns these codes.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
pub struct Key(pub u16);

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Input {
    Down(Key),
    Up(Key),
    Repeat(Key),
    Clock,
    /// Resolve before an external operation whose ordering must be preserved.
    Boundary,
}

/// Adapters change the generation on focus, IME, exclusion or hook changes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Context {
    pub generation: u64,
    pub enabled: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Definition<A> {
    pub keys: Vec<Key>,
    pub continuous: Vec<Key>,
    /// A held thumb's initial ratio can be resolved when its partner releases.
    #[serde(default)]
    pub continuous_thumb: Option<Key>,
    pub priority: i32,
    /// Commit this single only on release, for example a tap-only Space.
    pub on_release: bool,
    /// Let an OS repeat commit an otherwise uncommitted release tap.
    pub repeat_on_hold: bool,
    pub action: A,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LayoutError {
    InvalidKeys(usize),
    InvalidContinuousKeys(usize),
    DuplicateChord(usize),
    InvalidReleaseAction(usize),
}

#[derive(Clone)]
pub struct Layout<A> {
    definitions: std::sync::Arc<[Definition<A>]>,
    by_key: std::sync::Arc<BTreeMap<Key, Vec<usize>>>,
    legacy_order: std::sync::Arc<[Vec<Key>]>,
}

impl<A> Layout<A> {
    pub fn new(definitions: Vec<Definition<A>>) -> Result<Self, LayoutError> {
        Self::build(definitions, false)
    }

    fn build(mut definitions: Vec<Definition<A>>, legacy: bool) -> Result<Self, LayoutError> {
        let mut by_key: BTreeMap<Key, Vec<usize>> = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut legacy_order = Vec::new();
        for (index, definition) in definitions.iter_mut().enumerate() {
            if legacy {
                legacy_order.push(definition.keys.clone());
            }
            definition.keys.sort_unstable();
            if definition.keys.is_empty() || definition.keys.windows(2).any(|p| p[0] == p[1]) {
                return Err(LayoutError::InvalidKeys(index));
            }
            definition.continuous.sort_unstable();
            if definition.continuous.windows(2).any(|p| p[0] == p[1])
                || definition
                    .continuous
                    .iter()
                    .any(|k| definition.keys.binary_search(k).is_err())
                || (definition.keys.len() == 1 && !definition.continuous.is_empty())
                || definition
                    .continuous_thumb
                    .is_some_and(|key| definition.continuous.binary_search(&key).is_err())
            {
                return Err(LayoutError::InvalidContinuousKeys(index));
            }
            if (definition.on_release && definition.keys.len() != 1)
                || (definition.repeat_on_hold && !definition.on_release)
            {
                return Err(LayoutError::InvalidReleaseAction(index));
            }
            if !legacy && !seen.insert(definition.keys.clone()) {
                return Err(LayoutError::DuplicateChord(index));
            }
            for &key in &definition.keys {
                by_key.entry(key).or_default().push(index);
            }
        }
        Ok(Self {
            definitions: definitions.into(),
            by_key: by_key.into(),
            legacy_order: legacy_order.into(),
        })
    }

    pub fn definitions(&self) -> impl Iterator<Item = (&Definition<A>, &[Key])> {
        self.definitions
            .iter()
            .enumerate()
            .map(|(index, definition)| {
                let order = self.legacy_order.get(index).unwrap_or(&definition.keys);
                (definition, order.as_slice())
            })
    }

    pub fn definition(&self, index: usize) -> &Definition<A> {
        &self.definitions[index]
    }
}

impl<A: Clone + serde::Serialize> serde::Serialize for Layout<A> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut definitions = self.definitions.to_vec();
        for (definition, order) in definitions.iter_mut().zip(self.legacy_order.iter()) {
            definition.keys.clone_from(order);
        }
        serde::Serialize::serialize(&(!self.legacy_order.is_empty(), definitions), serializer)
    }
}

impl<'de, A: serde::Deserialize<'de>> serde::Deserialize<'de> for Layout<A> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (legacy, definitions) = serde::Deserialize::deserialize(deserializer)?;
        Self::build(definitions, legacy).map_err(|error| {
            serde::de::Error::custom(format!("invalid diagnostic layout: {error:?}"))
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Decision {
    pub at: Time,
    pub definition: usize,
    pub presses: Vec<PressId>,
    pub repeat: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CandidateRejection {
    NoOverlap,
    ReleasedBeforeCompletion,
    PressWindow,
    MinimumOverlap,
    Ratio,
    ClockLimit,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum CandidateStatus {
    WaitingForKeys,
    WaitingForTiming,
    Ready,
    Rejected(CandidateRejection),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CandidateReport {
    pub at: Time,
    pub keys: Vec<Key>,
    pub status: CandidateStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Diagnostics {
    pub candidates: Vec<CandidateReport>,
    pub truncated: bool,
}

#[derive(Debug, Default)]
pub struct Step {
    pub intercept: bool,
    pub decisions: Vec<Decision>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimeWentBackwards;

#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    Pending,
    Continuous,
    Consumed,
    Single(usize),
    ReleaseTap(usize),
}

struct Press {
    key: Key,
    down: Time,
    up: Option<Time>,
    next_down: Option<Time>,
    state: State,
}

pub struct Engine<A> {
    layout: Layout<A>,
    one_shot: Option<Layout<A>>,
    armed: bool,
    timing: Timing,
    context: Context,
    now: Time,
    next_id: PressId,
    latest_down: Option<PressId>,
    deadline: Option<Time>,
    presses: BTreeMap<PressId, Press>,
    diagnostics: Option<RefCell<Diagnostics>>,
    // None denotes a press canceled at a context/layout boundary.
    held: BTreeMap<Key, Option<PressId>>,
}

impl<A> Engine<A> {
    pub fn new(layout: Layout<A>, timing: Timing, context: Context) -> Self {
        Self {
            layout,
            one_shot: None,
            armed: false,
            timing,
            context,
            now: 0,
            next_id: 0,
            latest_down: None,
            deadline: None,
            presses: BTreeMap::new(),
            diagnostics: None,
            held: BTreeMap::new(),
        }
    }

    /// Collect a bounded set of candidate observations until taken by the caller.
    pub fn start_diagnostics(&mut self) {
        self.diagnostics = Some(RefCell::new(Diagnostics::default()));
    }

    pub fn finish_diagnostics(&mut self) -> Diagnostics {
        self.diagnostics
            .take()
            .map_or_else(Diagnostics::default, RefCell::into_inner)
    }

    pub fn is_idle(&self) -> bool {
        self.held.is_empty() && self.presses.is_empty() && !self.armed
    }

    pub fn has_pending_presses(&self) -> bool {
        self.presses
            .values()
            .any(|press| matches!(press.state, State::Pending | State::ReleaseTap(_)))
    }

    pub fn layout(&self) -> &Layout<A> {
        &self.layout
    }

    /// Resolve the definition index returned by this engine, including one-shot output.
    pub fn definition(&self, index: usize) -> &Definition<A> {
        if index < self.layout.definitions.len() {
            self.layout.definition(index)
        } else {
            self.one_shot
                .as_ref()
                .expect("one-shot table still installed")
                .definition(index - self.layout.definitions.len())
        }
    }

    /// Install after an input boundary. The table stays available for reading the
    /// step's decisions after its first match has consumed the one-shot state.
    pub fn arm_one_shot(&mut self, layout: Layout<A>) {
        self.one_shot = Some(layout);
        self.armed = true;
    }

    pub fn take_one_shot(&mut self) -> Option<Layout<A>> {
        self.armed = false;
        self.one_shot.take()
    }

    pub fn replace_layout(&mut self, layout: Layout<A>, timing: Timing) {
        self.swap_layout(layout, timing);
    }

    pub fn swap_layout(&mut self, layout: Layout<A>, timing: Timing) -> Layout<A> {
        self.cancel();
        self.timing = timing;
        std::mem::replace(&mut self.layout, layout)
    }

    /// For hook reattachment when the adapter can no longer observe old releases.
    pub fn reset_physical_state(&mut self) {
        self.cancel();
        self.held.clear();
    }

    fn cancel(&mut self) {
        self.armed = false;
        self.presses.clear();
        self.latest_down = None;
        self.deadline = None;
        self.held.values_mut().for_each(|id| *id = None);
    }

    pub fn step(
        &mut self,
        at: Time,
        context: Context,
        input: Input,
    ) -> Result<Step, TimeWentBackwards> {
        if at < self.now {
            return Err(TimeWentBackwards);
        }
        let mut step = Step::default();
        if context != self.context {
            self.cancel();
            self.context = context;
        }
        // Process deadlines strictly before this event first. At equality the
        // event is visible to the evaluator, in caller arrival order.
        while let Some(deadline) = self.next_deadline().filter(|&deadline| deadline < at) {
            self.now = deadline;
            self.resolve(&mut step.decisions, false);
        }
        self.now = at;

        match input {
            Input::Down(key) if self.held.contains_key(&key) => step.intercept = true,
            Input::Down(key) => {
                // The first subsequent physical down shortens a two-key lead interval.
                if let Some(id) = self.latest_down.take()
                    && let Some(press) = self.presses.get_mut(&id)
                {
                    press.next_down = Some(at);
                }
                if self.context.enabled
                    && (self.layout.by_key.contains_key(&key)
                        || self.armed
                            && self
                                .one_shot
                                .as_ref()
                                .is_some_and(|plane| plane.by_key.contains_key(&key)))
                {
                    let id = self.next_id;
                    self.next_id = id.checked_add(1).expect("press ID exhausted");
                    self.latest_down = Some(id);
                    self.held.insert(key, Some(id));
                    self.presses.insert(
                        id,
                        Press {
                            key,
                            down: at,
                            up: None,
                            next_down: None,
                            state: State::Pending,
                        },
                    );
                    step.intercept = true;
                }
            }
            Input::Up(key) => {
                if let Some(id) = self.held.remove(&key) {
                    if let Some(id) = id {
                        let press = self.presses.get_mut(&id).unwrap();
                        press.up = Some(at);
                        if let State::ReleaseTap(definition) = press.state {
                            step.decisions.push(Decision {
                                at,
                                definition,
                                presses: vec![id],
                                repeat: false,
                            });
                        }
                    }
                    step.intercept = true;
                }
            }
            Input::Repeat(key) => {
                step.intercept = self.held.contains_key(&key);
                if let Some(Some(id)) = self.held.get(&key)
                    && let Some(definition) = self.repeat_definition(*id)
                {
                    self.presses.get_mut(id).unwrap().state = State::Single(definition);
                    step.decisions.push(Decision {
                        at,
                        definition,
                        presses: vec![*id],
                        repeat: true,
                    });
                }
            }
            Input::Clock | Input::Boundary => {}
        }
        self.resolve(&mut step.decisions, input == Input::Boundary);
        Ok(step)
    }

    fn repeat_definition(&self, id: PressId) -> Option<usize> {
        match self.presses[&id].state {
            State::Single(definition) if self.anchor().is_none() => Some(definition),
            State::ReleaseTap(definition)
                if self.layout.definition(definition).repeat_on_hold && self.anchor().is_none() =>
            {
                Some(definition)
            }
            State::Pending if !matches!(self.timing, Timing::Fixed { .. }) && !self.armed => {
                // Ratio strategies can still wait for a future key when the OS
                // starts a long-press repeat. Close that wait only for a solo
                // press, never for a chord that already has all its keys.
                let key = self.presses[&id].key;
                let definition = self
                    .layout
                    .by_key
                    .get(&key)?
                    .iter()
                    .copied()
                    .find(|&index| self.layout.definition(index).repeat_on_hold)?;
                if self
                    .presses
                    .iter()
                    .any(|(&other, press)| other != id && press.state == State::Pending)
                {
                    return None;
                }
                let candidates = self.candidates(id, &self.layout);
                (candidates.release_tap == Some(definition)
                    && candidates.best.is_none()
                    && !candidates.complete_chord_waiting)
                    .then_some(definition)
            }
            _ => None,
        }
    }

    fn anchor(&self) -> Option<PressId> {
        self.presses
            .iter()
            .find_map(|(&id, p)| (p.state == State::Pending).then_some(id))
    }

    fn legacy_precedes(
        &self,
        layout: &Layout<A>,
        candidate: usize,
        previous: usize,
        ids: &[PressId],
    ) -> bool {
        let order = &layout.legacy_order;
        if order.is_empty() {
            return false;
        }
        let press_order = |index: usize| {
            order[index]
                .iter()
                .map(|key| ids.iter().find(|id| self.presses[id].key == *key).unwrap())
        };
        press_order(candidate).lt(press_order(previous))
    }

    /// The next clock event that may change the oldest unresolved decision.
    pub fn next_deadline(&self) -> Option<Time> {
        self.deadline
    }

    fn resolve(&mut self, decisions: &mut Vec<Decision>, boundary: bool) {
        self.deadline = None;
        while let Some(anchor) = self.anchor() {
            let one_shot = self
                .one_shot
                .as_ref()
                .filter(|_| self.armed)
                .map(|plane| self.candidates(anchor, plane))
                .filter(|candidate| {
                    candidate.best.is_some() || (!boundary && candidate.waiting_length != 0)
                });
            let shifted = one_shot.is_some();
            let layout = if shifted {
                self.one_shot.as_ref().unwrap()
            } else {
                &self.layout
            };
            let Candidates {
                best,
                deadline,
                waiting_length,
                release_tap,
                ..
            } = one_shot.unwrap_or_else(|| self.candidates(anchor, layout));
            if let Some((definition, ids)) = best
                && (boundary || layout.definition(definition).keys.len() >= waiting_length)
            {
                let rule = layout.definition(definition);
                for id in &ids {
                    let press = self.presses.get_mut(id).unwrap();
                    press.state = if shifted {
                        State::Consumed
                    } else if rule.keys.len() == 1 {
                        State::Single(definition)
                    } else if rule.continuous.binary_search(&press.key).is_ok() {
                        State::Continuous
                    } else {
                        State::Consumed
                    };
                }
                decisions.push(Decision {
                    at: self.now,
                    definition: if shifted {
                        self.layout.definitions.len() + definition
                    } else {
                        definition
                    },
                    presses: ids,
                    repeat: false,
                });
                if shifted {
                    self.armed = false;
                }
            } else if !shifted
                && let Some(definition) = release_tap
                && (waiting_length == 1 || boundary)
            {
                // Once no chord can use this press, wait for Up without
                // making this tap the anchor for every later letter.
                self.presses.get_mut(&anchor).unwrap().state = State::ReleaseTap(definition);
            } else if waiting_length == 0 || boundary {
                // The key was present only as part of a chord. No solo action.
                self.presses.get_mut(&anchor).unwrap().state = State::Consumed;
            } else {
                self.deadline = deadline;
                break;
            }
            self.remove_finished();
        }
        self.remove_finished();
    }

    fn remove_finished(&mut self) {
        let oldest = self.anchor().map(|id| self.presses[&id].down);
        self.presses.retain(|_, p| {
            p.up.is_none()
                || p.state == State::Pending
                || (p.state == State::Continuous && oldest.is_some_and(|down| down < p.up.unwrap()))
        });
    }

    fn candidates(&self, anchor: PressId, layout: &Layout<A>) -> Candidates {
        let key = self.presses[&anchor].key;
        let mut candidates = Candidates::default();
        let mut ids = Vec::with_capacity(4);
        for &index in layout.by_key.get(&key).into_iter().flatten() {
            ids.clear();
            self.match_keys(anchor, (layout, index), &mut ids, 0, false, &mut candidates);
        }
        candidates
    }

    fn match_keys(
        &self,
        anchor: PressId,
        entry: (&Layout<A>, usize),
        ids: &mut Vec<PressId>,
        offset: usize,
        missing: bool,
        candidates: &mut Candidates,
    ) {
        let (layout, index) = entry;
        let rule = layout.definition(index);
        let Some(&key) = rule.keys.get(offset) else {
            let status = if rule.on_release && self.presses[&anchor].up.is_none() {
                Status::Waiting(None)
            } else {
                self.timing
                    .evaluate(self.now, ids, &self.presses, missing, rule)
            };
            candidates.record(self, entry, ids, status, missing);
            return;
        };
        if key == self.presses[&anchor].key {
            ids.push(anchor);
            self.match_keys(anchor, entry, ids, offset + 1, missing, candidates);
            ids.pop();
            return;
        }

        let mut has_active = false;
        let continuous = rule.continuous.binary_search(&key).is_ok();
        for (&id, press) in &self.presses {
            let reusable = continuous && press.state == State::Continuous;
            if press.key != key || !(reusable || press.state == State::Pending) {
                continue;
            }
            has_active |= press.up.is_none();
            ids.push(id);
            self.match_keys(anchor, entry, ids, offset + 1, missing, candidates);
            ids.pop();
        }
        // A released press can be evaluated as history or be replaced by a future press.
        if !has_active {
            self.match_keys(anchor, entry, ids, offset + 1, true, candidates);
        }
    }
}

#[derive(Default)]
struct Candidates {
    best: Option<(usize, Vec<PressId>)>,
    deadline: Option<Time>,
    waiting_length: usize,
    release_tap: Option<usize>,
    complete_chord_waiting: bool,
}

impl Candidates {
    fn record<A>(
        &mut self,
        engine: &Engine<A>,
        entry: (&Layout<A>, usize),
        ids: &[PressId],
        status: Status,
        missing: bool,
    ) {
        let (layout, index) = entry;
        let rule = layout.definition(index);
        if let Some(diagnostics) = &engine.diagnostics {
            let mut diagnostics = diagnostics.borrow_mut();
            if diagnostics.candidates.len() < 64 {
                let status = match status {
                    Status::Rejected(reason) => CandidateStatus::Rejected(reason),
                    Status::Waiting(_) if missing => CandidateStatus::WaitingForKeys,
                    Status::Waiting(_) => CandidateStatus::WaitingForTiming,
                    Status::Ready => CandidateStatus::Ready,
                };
                diagnostics.candidates.push(CandidateReport {
                    at: engine.now,
                    keys: rule.keys.clone(),
                    status,
                });
            } else {
                diagnostics.truncated = true;
            }
        }
        match status {
            Status::Rejected(_) => {}
            Status::Waiting(deadline) => {
                self.complete_chord_waiting |= !missing && rule.keys.len() > 1;
                if rule.on_release {
                    self.release_tap = Some(index);
                }
                self.waiting_length = self.waiting_length.max(rule.keys.len());
                if let Some(deadline) = deadline {
                    self.deadline = Some(
                        self.deadline
                            .map_or(deadline, |current| current.min(deadline)),
                    );
                }
            }
            Status::Ready => {
                if let Some((previous, _)) = &self.best {
                    let previous_rule = layout.definition(*previous);
                    if (rule.keys.len(), rule.priority)
                        < (previous_rule.keys.len(), previous_rule.priority)
                    {
                        return;
                    }
                }
                let mut ids = ids.to_vec();
                ids.sort_unstable();
                let replace = self.best.as_ref().is_none_or(|(previous, previous_ids)| {
                    let previous_rule = layout.definition(*previous);
                    let rank = (rule.keys.len(), rule.priority, std::cmp::Reverse(&ids));
                    let previous_rank = (
                        previous_rule.keys.len(),
                        previous_rule.priority,
                        std::cmp::Reverse(previous_ids),
                    );
                    rank > previous_rank
                        || (rank == previous_rank
                            && engine.legacy_precedes(layout, index, *previous, &ids))
                });
                if replace {
                    self.best = Some((index, ids));
                }
            }
        }
    }
}
