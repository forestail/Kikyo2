use std::io;
use std::path::Path;
use std::sync::Arc;

use kikyo_core::legacy::KeyStroke;
use kikyo_core::{Context, Diagnostics, Input, Time};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::profile::Planes;
use crate::telemetry::Commit;
use crate::typing::Typing;

const SCHEMA: u32 = 1;
const MAX_EVENTS: usize = 8192;
pub const MAX_REPORT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Event {
    Start {
        planes: Arc<Planes>,
        skipped_steps: u64,
    },
    Replace {
        planes: Arc<Planes>,
    },
    CancelLayers,
    ResetPhysicalState,
    Step {
        at: Time,
        context: Context,
        input: Input,
        ime_keys_enabled: bool,
        captured: bool,
        strokes: Vec<KeyStroke>,
        commits: Vec<Commit>,
        candidates: Diagnostics,
    },
    Hook {
        at: Time,
        context: Context,
        input: Input,
        captured: bool,
    },
    Adapter {
        at: Time,
        generation: u64,
        status: std::borrow::Cow<'static, str>,
        requested: usize,
        accepted: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        os_error: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        windows_input: Option<WindowsInput>,
    },
}

#[derive(Serialize, Deserialize)]
pub(crate) struct WindowsInput {
    pub started_at: Time,
    pub keys: Vec<WindowsKey>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct WindowsKey {
    pub virtual_key: u16,
    pub scan_code: u16,
    pub flags: u32,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Report {
    pub schema: u32,
    pub session: u64,
    version: String,
    os: String,
    arch: String,
    pub dropped: u64,
    pub omitted: u64,
    pub ended_with_resident: bool,
    pub notes: Notes,
    events: Vec<Event>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Notes {
    expected: String,
    actual: String,
    reproduction: String,
}

impl Report {
    pub fn new(session: u64) -> Self {
        Self {
            schema: SCHEMA,
            session,
            version: env!("CARGO_PKG_VERSION").into(),
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            dropped: 0,
            omitted: 0,
            ended_with_resident: false,
            notes: Notes::default(),
            events: Vec::new(),
        }
    }

    pub fn push(&mut self, event: Event) {
        if self.events.len() < MAX_EVENTS {
            self.events.push(event);
        } else {
            self.omitted += 1;
        }
    }

    fn replay(&self) -> Result<serde_json::Value, String> {
        if self.schema != SCHEMA {
            return Err(format!("unsupported diagnostic schema {}", self.schema));
        }
        let mut typing = None;
        let mut previous_at = None;
        let mut differences = Vec::new();
        let mut recognition = Vec::new();
        let mut adapter = Vec::new();
        let mut hook_events = 0;
        let mut delivery_shortfalls = 0usize;
        let mut accepted_by_os = 0usize;
        let mut posted_unconfirmed = 0usize;
        let mut discarded_items = 0usize;
        let mut steps = 0;
        let mut skipped_steps = 0;
        let mut outputs = 0;
        for (index, event) in self.events.iter().enumerate() {
            match event {
                Event::Start {
                    planes,
                    skipped_steps: skipped,
                } => {
                    if typing.is_some() {
                        return Err("duplicate replay start".into());
                    }
                    skipped_steps = *skipped;
                    typing = Some(Typing::new(
                        (**planes).clone(),
                        Context {
                            generation: 0,
                            enabled: false,
                        },
                    ));
                }
                Event::Replace { planes } => {
                    if let Some(typing) = &mut typing {
                        typing.replace((**planes).clone());
                    }
                }
                Event::CancelLayers => {
                    if let Some(typing) = &mut typing {
                        typing.cancel_layers();
                    }
                }
                Event::ResetPhysicalState => {
                    if let Some(typing) = &mut typing {
                        typing.reset_physical_state();
                    }
                }
                Event::Step {
                    at,
                    context,
                    input,
                    ime_keys_enabled,
                    captured,
                    strokes,
                    commits,
                    candidates,
                } => {
                    let typing = typing
                        .as_mut()
                        .ok_or("diagnostic steps precede replay start")?;
                    if previous_at.is_some_and(|previous| *at < previous) {
                        return Err(format!("time moved backwards at event {}", index + 1));
                    }
                    previous_at = Some(*at);
                    let (actual_capture, actual_strokes, actual_commits, actual_candidates) =
                        typing.replay_step(*at, *context, *input, *ime_keys_enabled);
                    steps += 1;
                    outputs += strokes.len();
                    recognition.push(json!({
                        "event": index + 1, "us": at, "input": input, "context": context,
                        "captured": captured, "strokes": strokes, "commits": commits, "candidates": candidates,
                    }));
                    if *captured != actual_capture
                        || *strokes != actual_strokes
                        || *commits != actual_commits
                        || *candidates != actual_candidates
                    {
                        differences.push(json!({
                            "event": index + 1, "us": at, "input": input,
                            "recorded": {"captured": captured, "strokes": strokes, "commits": commits, "candidates": candidates},
                            "replayed": {"captured": actual_capture, "strokes": actual_strokes, "commits": actual_commits, "candidates": actual_candidates},
                        }));
                    }
                }
                Event::Adapter {
                    status,
                    requested,
                    accepted,
                    ..
                } => {
                    match status.as_ref() {
                        "send_input" | "ime_control_message" => {
                            accepted_by_os = accepted_by_os.saturating_add(*accepted);
                            delivery_shortfalls = delivery_shortfalls
                                .saturating_add(requested.saturating_sub(*accepted));
                        }
                        "cg_event_posted_unconfirmed" => {
                            posted_unconfirmed = posted_unconfirmed.saturating_add(*accepted);
                            delivery_shortfalls = delivery_shortfalls
                                .saturating_add(requested.saturating_sub(*accepted));
                        }
                        "focus_changed_before_send" | "focus_changed_before_ime_control" => {
                            delivery_shortfalls = delivery_shortfalls.saturating_add(*requested);
                        }
                        _ => {
                            discarded_items =
                                discarded_items.saturating_add(requested.saturating_sub(*accepted))
                        }
                    }
                    adapter.push(json!({"event": index + 1, "observation": event}));
                }
                Event::Hook { .. } => {
                    hook_events += 1;
                    adapter.push(json!({"event": index + 1, "observation": event}));
                }
            }
        }
        Ok(json!({
            "recorded_version": self.version,
            "replay_version": env!("CARGO_PKG_VERSION"),
            "recorded_os": self.os, "recorded_arch": self.arch,
            "steps": steps, "planned_strokes": outputs,
            "hook_events": hook_events,
            "delivery": {
                "accepted_by_os": accepted_by_os,
                "posted_unconfirmed": posted_unconfirmed,
                "shortfall": delivery_shortfalls,
                "discarded_queue_items": discarded_items,
            },
            "replay_started": typing.is_some(),
            "complete": typing.is_some() && self.dropped == 0 && self.omitted == 0 && skipped_steps == 0,
            "dropped": self.dropped, "omitted": self.omitted, "skipped_steps": skipped_steps,
            "ended_with_resident": self.ended_with_resident,
            "notes": self.notes, "differences": differences, "recognition": recognition, "adapter": adapter,
        }))
    }
}

pub(crate) fn read(path: &Path) -> io::Result<Report> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_REPORT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_REPORT_BYTES {
        return Err(io::Error::other("diagnostic report exceeds the size limit"));
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

pub(crate) fn run(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;
    let report = read(path)?;
    let result = report.replay()?;
    let mut stdout = io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, &result)?;
    writeln!(stdout)?;
    if result["differences"]
        .as_array()
        .is_some_and(|differences| !differences.is_empty())
    {
        return Err("replayed recognition differs from the recording".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{LiveIme, LiveSnapshot, Selection};
    use crate::telemetry;
    use kikyo_core::Timing;
    use kikyo_core::legacy::physical_key;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    fn planes(profile: &str) -> Planes {
        let (selection, _) = Selection::settings(&format!("profile={profile}")).unwrap();
        let (_, planes, _) = LiveSnapshot::initial(&selection, None, LiveIme::Always.into());
        assert!(planes.active);
        planes
    }

    #[test]
    fn report_limit_preserves_its_beginning_and_marks_omissions() {
        let mut report = Report::new(1);
        report.push(Event::Start {
            planes: Arc::new(planes("shingeta")),
            skipped_steps: 0,
        });
        for _ in 0..MAX_EVENTS {
            report.push(Event::CancelLayers);
        }
        assert_eq!(report.events.len(), MAX_EVENTS);
        assert!(matches!(report.events[0], Event::Start { .. }));
        assert_eq!(report.omitted, 1);
        assert_eq!(report.replay().unwrap()["complete"], false);
    }

    #[test]
    fn stopped_report_replays_bundled_layouts_and_keeps_delivery_failure() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let config =
            std::env::temp_dir().join(format!("kikyo-diag-{}-{stamp}.ini", std::process::id()));
        std::fs::write(&config, "").unwrap();
        let context = Context {
            enabled: true,
            generation: 1,
        };
        let mut shingeta = planes("shingeta");
        shingeta.timing = Timing::Overlap {
            minimum_percent: 35,
        };
        let mut typing = Typing::new(shingeta, context);
        typing.start_statistics(&config);
        telemetry::settings(&config, "statistics-trace-start").unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);
        let wait_for = |field: &str| {
            while telemetry::settings(&config, "statistics-read").unwrap()[field] != true {
                assert!(Instant::now() < deadline, "worker did not publish {field}");
                std::thread::sleep(Duration::from_millis(15));
            }
        };
        wait_for("diagnosticRecording");
        let a = physical_key(0x1e, false);
        let o = physical_key(0x18, false);
        let space = physical_key(0x39, false);
        let e = physical_key(0x12, false);
        let k = physical_key(0x25, false);
        let m = physical_key(0x32, false);
        for (at, input) in [
            (10, Input::Down(a)),
            (24, Input::Down(o)),
            (39, Input::Up(a)),
            (75, Input::Up(o)),
            (100, Input::Down(a)),
            (160, Input::Down(o)),
            (190, Input::Up(o)),
            (195, Input::Up(a)),
        ] {
            typing.step(at * 1000, context, input, false, |_| {});
        }
        typing.adapter(196_000, context, "send_input", 10, 0);
        typing.cancel_layers();
        let context = Context {
            enabled: true,
            generation: 2,
        };
        typing.replace(planes("naginata-horizontal"));
        for (at, input) in [
            (200, Input::Down(k)),
            (205, Input::Down(e)),
            (210, Input::Down(m)),
            (245, Input::Up(m)),
            (248, Input::Up(e)),
            (250, Input::Up(k)),
            (260, Input::Down(space)),
            (280, Input::Up(space)),
            (300, Input::Down(space)),
            (310, Input::Down(e)),
            (340, Input::Up(e)),
            (350, Input::Down(k)),
            (380, Input::Up(k)),
            (390, Input::Up(space)),
        ] {
            typing.step(at * 1000, context, input, false, |_| {});
        }
        telemetry::settings(&config, "statistics-trace-stop").unwrap();
        wait_for("diagnosticReady");
        let mut report = telemetry::diagnostic_report(&config).unwrap();
        let replay = report.replay().unwrap();
        assert_eq!(replay["differences"], json!([]));
        assert_eq!(replay["complete"], true);
        assert_eq!(replay["steps"], 22);
        let recognition = replay["recognition"].as_array().unwrap();
        let commits_at = |times: &[u64]| {
            recognition
                .iter()
                .filter(|step| times.contains(&step["us"].as_u64().unwrap()))
                .flat_map(|step| step["commits"].as_array().unwrap())
                .map(|commit| commit["keys"].as_array().unwrap().len())
                .collect::<Vec<_>>()
        };
        assert_eq!(commits_at(&[39_000, 75_000]), [1, 1]);
        assert_eq!(commits_at(&[190_000, 195_000]), [2]);
        assert!(commits_at(&[210_000, 245_000, 248_000, 250_000]).contains(&3));
        assert!(
            replay["adapter"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["observation"]["status"] == "send_input"
                    && entry["observation"]["accepted"] == 0)
        );
        let entry = report
            .events
            .iter_mut()
            .find(|event| matches!(event, Event::Step { .. }))
            .unwrap();
        if let Event::Step { captured, .. } = entry {
            *captured = !*captured;
        }
        assert_eq!(
            report.replay().unwrap()["differences"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        drop(typing);
        for suffix in [
            "diagnostic.json",
            "diagnostic-status.json",
            "statistics-control.json",
        ] {
            let mut path = config.as_os_str().to_owned();
            path.push(format!(".{suffix}"));
            std::fs::remove_file(std::path::PathBuf::from(path)).unwrap();
        }
        std::fs::remove_file(config).unwrap();
    }
}
