use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kikyo_core::{CandidateRejection, CandidateStatus, Context, Diagnostics, Input, Time};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const STATS: u8 = 1;
pub(crate) const TRACE: u8 = 2;
const TRACE_LIMIT: usize = 512;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Controls {
    enabled: bool,
    clear: u64,
    trace_until: u64,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Statistics {
    cleared: u64,
    records: BTreeMap<String, Counts>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Counts {
    physical: u64,
    output: u64,
    keys: BTreeMap<u16, u64>,
    legacy_keys: BTreeMap<String, u64>,
    start_date: Option<String>,
    last_updated_date: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Commit {
    pub at: Time,
    pub keys: Vec<u16>,
    pub repeat: bool,
}

struct Sample {
    layout: Arc<str>,
    at: Time,
    input: Input,
    context: Context,
    captured: bool,
    output: usize,
    flags: u8,
    commits: Vec<Commit>,
    diagnostics: Diagnostics,
    clear: u64,
}

pub(crate) struct Recorder {
    sender: Option<SyncSender<Sample>>,
    flags: Arc<AtomicU8>,
    dropped: Arc<AtomicU64>,
    clear: Arc<AtomicU64>,
    worker: Option<JoinHandle<()>>,
}

impl Recorder {
    pub fn start(config: &Path) -> io::Result<Self> {
        let config = config.canonicalize()?;
        let (sender, receiver) = mpsc::sync_channel::<Sample>(4096);
        let flags = Arc::new(AtomicU8::new(0));
        let dropped = Arc::new(AtomicU64::new(0));
        let worker_flags = flags.clone();
        let worker_dropped = dropped.clone();
        let stats_path = companion(&config, "statistics.json");
        let control_path = companion(&config, "statistics-control.json");
        let trace_path = companion(&config, "keystrokes.json");
        let mut stats: Statistics = read(&stats_path)?;
        let mut controls: Controls = read(&control_path)?;
        let clear = Arc::new(AtomicU64::new(controls.clear));
        let worker_clear = clear.clone();
        let mut ignore_trace_until = controls.trace_until;
        flags.store(u8::from(controls.enabled) * STATS, Relaxed);
        let worker = thread::Builder::new()
            .name("kikyo-statistics".into())
            .spawn(move || {
                let _ = fs::remove_file(&trace_path);
                let mut dirty = false;
                let mut trace = VecDeque::with_capacity(TRACE_LIMIT);
                let mut trace_dirty = false;
                let mut next = Instant::now();
                loop {
                    if Instant::now() >= next {
                        match read::<Controls>(&control_path) {
                            Ok(current) => controls = current,
                            Err(error) => eprintln!("Kikyo2 statistics: {error}"),
                        }
                        if controls.clear != stats.cleared {
                            stats.records.clear();
                            stats.cleared = controls.clear;
                            worker_clear.store(controls.clear, Relaxed);
                            dirty = true;
                        }
                        if controls.trace_until != ignore_trace_until {
                            ignore_trace_until = 0;
                        }
                        let tracing = controls.trace_until != ignore_trace_until
                            && controls.trace_until > seconds();
                        let previous = worker_flags.swap(
                            (u8::from(controls.enabled) * STATS) | (u8::from(tracing) * TRACE),
                            Relaxed,
                        );
                        if tracing && previous & TRACE == 0 {
                            trace.clear();
                            trace_dirty = true;
                        }
                        if dirty {
                            dirty = !flush(&stats_path, &stats);
                        }
                        if trace_dirty {
                            trace_dirty = !flush(&trace_path, &trace);
                        }
                        next = Instant::now() + Duration::from_millis(500);
                    }
                    match receiver.recv_timeout(next.saturating_duration_since(Instant::now())) {
                        Ok(sample) => {
                            if sample.flags & STATS != 0
                                && controls.enabled
                                && sample.clear == stats.cleared
                            {
                                let record =
                                    stats.records.entry(sample.layout.to_string()).or_default();
                                if let Input::Down(key) = sample.input {
                                    record.physical += 1;
                                    *record.keys.entry(key.0).or_default() += 1;
                                }
                                record.output += sample.output as u64;
                                dirty = true;
                            }
                            if sample.flags & TRACE != 0 && worker_flags.load(Relaxed) & TRACE != 0
                            {
                                if trace.len() == TRACE_LIMIT {
                                    trace.pop_front();
                                }
                                trace.push_back(json!({
                                    "layout": sample.layout.as_ref(),
                                    "us": sample.at,
                                    "event": format!("{:?}",sample.input),
                                    "generation": sample.context.generation,
                                    "enabled": sample.context.enabled,
                                    "captured": sample.captured,
                                    "output": sample.output,
                                    "commits": sample.commits,
                                    "candidates": sample.diagnostics.candidates.iter().map(|candidate| {
                                        json!({
                                            "at": candidate.at,
                                            "keys": candidate.keys.iter().map(|key| key.0).collect::<Vec<_>>(),
                                            "status": candidate_label(candidate.status),
                                        })
                                    }).collect::<Vec<_>>(),
                                    "truncated": sample.diagnostics.truncated,
                                    "dropped": worker_dropped.load(Relaxed),
                                }));
                                trace_dirty = true;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => (),
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                if dirty {
                    flush(&stats_path, &stats);
                }
                let _ = fs::remove_file(trace_path);
            })?;
        Ok(Self {
            sender: Some(sender),
            flags,
            dropped,
            worker: Some(worker),
            clear,
        })
    }

    pub fn flags(&self) -> u8 {
        self.flags.load(Relaxed)
    }

    pub fn record(
        &self,
        layout: &Arc<str>,
        at: Time,
        input: Input,
        context: Context,
        result: (bool, usize, Vec<Commit>, Diagnostics),
        flags: u8,
    ) {
        let (captured, output, commits, diagnostics) = result;
        let collect = flags & STATS != 0
            && context.enabled
            && (matches!(input, Input::Down(_)) || output != 0);
        let trace = flags & TRACE != 0
            && (!matches!(input, Input::Clock)
                || output != 0
                || !commits.is_empty()
                || !diagnostics.candidates.is_empty());
        if (collect || trace)
            && self.sender.as_ref().is_some_and(|sender| {
                sender
                    .try_send(Sample {
                        layout: layout.clone(),
                        at,
                        input,
                        context,
                        captured,
                        output,
                        flags: (u8::from(collect) * STATS) | (u8::from(trace) * TRACE),
                        commits,
                        diagnostics,
                        clear: self.clear.load(Relaxed),
                    })
                    .is_err()
            })
        {
            self.dropped.fetch_add(1, Relaxed);
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn candidate_label(status: CandidateStatus) -> &'static str {
    match status {
        CandidateStatus::WaitingForKeys => "追加のキー待ち",
        CandidateStatus::WaitingForTiming => "時間条件の確定待ち",
        CandidateStatus::Ready => "時間条件成立",
        CandidateStatus::Rejected(reason) => match reason {
            CandidateRejection::NoOverlap => "共通の押下時間なし",
            CandidateRejection::ReleasedBeforeCompletion => "全キーが揃う前に離鍵",
            CandidateRejection::PressWindow => "押下差が上限を超過",
            CandidateRejection::MinimumOverlap => "共通の押下時間が下限未満",
            CandidateRejection::Ratio => "時間比が閾値外",
            CandidateRejection::ClockLimit => "時刻の上限",
        },
    }
}

fn seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn companion(config: &Path, suffix: &str) -> PathBuf {
    let mut name = config.as_os_str().to_owned();
    name.push(".");
    name.push(suffix);
    name.into()
}

fn read<T: for<'a> Deserialize<'a> + Default>(path: &Path) -> io::Result<T> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error),
    }
}

fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    match fs::read(path) {
        Ok(original) => crate::profile::save_file(path, &original, &bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            crate::settings::create_new(path, &bytes)
        }
        Err(error) => Err(error),
    }
}

fn flush(path: &Path, value: &impl Serialize) -> bool {
    if let Err(error) = write(path, value) {
        eprintln!("Kikyo2 statistics: {}: {error}", path.display());
        return false;
    }
    true
}

pub(crate) fn settings(path: &Path, op: &str) -> io::Result<Value> {
    let path = path.canonicalize()?;
    let control_path = companion(&path, "statistics-control.json");
    let control_before = match fs::read(&control_path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut controls: Controls = control_before
        .as_deref()
        .map(serde_json::from_slice)
        .transpose()?
        .unwrap_or_default();
    match op {
        "statistics-enable" => controls.enabled = true,
        "statistics-disable" => controls.enabled = false,
        "statistics-clear" => {
            controls.clear = controls
                .clear
                .checked_add(1)
                .ok_or_else(|| io::Error::other("clear counter exhausted"))?
        }
        "statistics-trace-start" => controls.trace_until = seconds() + 60,
        "statistics-trace-stop" => controls.trace_until = 0,
        "statistics-read" | "statistics-export" => (),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unknown statistics operation",
            ));
        }
    }
    if !matches!(op, "statistics-read" | "statistics-export") {
        let bytes = serde_json::to_vec_pretty(&controls)?;
        if let Some(before) = &control_before {
            crate::profile::save_file(&control_path, before, &bytes)?;
        } else {
            crate::settings::create_new(&control_path, &bytes)?;
        }
    }
    let mut stats: Statistics = read(&companion(&path, "statistics.json"))?;
    if stats.cleared != controls.clear {
        stats.records.clear();
    }
    let trace: Vec<Value> = read(&companion(&path, "keystrokes.json"))?;
    let export = if op == "statistics-export" {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis();
        let export = companion(&path, &format!("statistics-{stamp}.json"));
        crate::settings::create_new(&export, &serde_json::to_vec_pretty(&stats)?)?;
        Some(export)
    } else {
        None
    };
    Ok(
        json!({"statistics":stats.records, "enabled":controls.enabled,
        "tracing":controls.trace_until > seconds(), "trace":trace, "export":export}),
    )
}

#[derive(Deserialize)]
struct OldStatistics {
    #[serde(default)]
    records: Vec<OldRecord>,
}

#[derive(Deserialize)]
struct OldRecord {
    layout_name: String,
    start_date: String,
    last_updated_date: String,
    physical_keystrokes: u64,
    output_virtual_keys: u64,
    #[serde(default)]
    key_counts: BTreeMap<String, u64>,
}

pub(crate) fn import(input: &Path, config: &Path, map: &str) -> io::Result<()> {
    use kikyo_core::legacy::{KeyboardMap, new_ax, new_jis_106, new_us_101};
    let map = match map {
        "jis106" => new_jis_106(),
        "us101" => new_us_101(),
        "ax" => new_ax(),
        path => KeyboardMap::from_bytes(&fs::read(path)?).map_err(io::Error::other)?,
    };
    let _instance = crate::resident_instance::ResidentInstance::acquire()?;
    let input: OldStatistics = serde_json::from_slice(&fs::read(input)?)?;
    let config = config.canonicalize()?;
    let mut stats = Statistics {
        cleared: read::<Controls>(&companion(&config, "statistics-control.json"))?.clear,
        ..Statistics::default()
    };
    for old in input.records {
        let mut counts = Counts {
            physical: old.physical_keystrokes,
            output: old.output_virtual_keys,
            start_date: Some(old.start_date),
            last_updated_date: Some(old.last_updated_date),
            ..Counts::default()
        };
        for (name, count) in old.key_counts {
            if let Some(key) = map.key_named(&name) {
                let total = counts.keys.entry(key.0).or_default();
                *total = total
                    .checked_add(count)
                    .ok_or_else(|| io::Error::other("legacy key count overflow"))?;
            } else {
                counts.legacy_keys.insert(name, count);
            }
        }
        if stats.records.insert(old.layout_name, counts).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "duplicate legacy layout name",
            ));
        }
    }
    crate::settings::create_new(
        &companion(&config, "statistics.json"),
        &serde_json::to_vec_pretty(&stats)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kikyo_core::Key;

    #[test]
    fn settings_and_worker_record_export_clear_and_restore() {
        let dir = std::env::temp_dir().join(format!("kikyo-statistics-{}", std::process::id()));
        let _ = fs::create_dir(&dir);
        let config = dir.join(format!(
            "settings-{}.ini",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::write(&config, "").unwrap();
        let recorder = Recorder::start(&config).unwrap();
        assert_eq!(recorder.flags(), 0);
        settings(&config, "statistics-enable").unwrap();
        settings(&config, "statistics-trace-start").unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while recorder.flags() != STATS | TRACE {
            assert!(Instant::now() < deadline, "worker did not observe controls");
            thread::sleep(Duration::from_millis(15));
        }
        let active = Context {
            enabled: true,
            generation: 4,
        };
        let name: Arc<str> = "新下駄".into();
        recorder.record(
            &name,
            1000,
            Input::Down(Key(30)),
            active,
            (true, 0, vec![], Diagnostics::default()),
            STATS | TRACE,
        );
        recorder.record(
            &name,
            2000,
            Input::Up(Key(30)),
            active,
            (
                true,
                2,
                vec![Commit {
                    at: 2000,
                    keys: vec![30],
                    repeat: false,
                }],
                Diagnostics::default(),
            ),
            STATS | TRACE,
        );
        recorder.record(
            &name,
            3000,
            Input::Down(Key(31)),
            Context {
                enabled: false,
                ..active
            },
            (false, 0, vec![], Diagnostics::default()),
            STATS,
        );
        let result = loop {
            let result = settings(&config, "statistics-read").unwrap();
            if result["trace"].as_array().unwrap().len() == 2 {
                break result;
            }
            assert!(Instant::now() < deadline, "worker did not publish results");
            thread::sleep(Duration::from_millis(15));
        };
        assert_eq!(result["statistics"]["新下駄"]["physical"], 1);
        assert_eq!(result["statistics"]["新下駄"]["output"], 2);
        assert_eq!(result["statistics"]["新下駄"]["keys"]["30"], 1);
        assert_eq!(result["trace"][1]["commits"][0]["keys"][0], 30);

        let result = settings(&config, "statistics-export").unwrap();
        let exported = PathBuf::from(result["export"].as_str().unwrap());
        let export: Statistics = read(&exported).unwrap();
        assert!(export.records.contains_key("新下駄"));
        drop(recorder);
        assert!(!companion(&config, "keystrokes.json").exists());
        let recorder = Recorder::start(&config).unwrap();
        assert_eq!(
            settings(&config, "statistics-read").unwrap()["statistics"]["新下駄"]["physical"],
            1
        );
        settings(&config, "statistics-trace-stop").unwrap();
        settings(&config, "statistics-clear").unwrap();
        assert_eq!(
            settings(&config, "statistics-read").unwrap()["statistics"],
            json!({})
        );
        drop(recorder);
        for file in [
            config.clone(),
            exported,
            companion(&config, "statistics.json"),
            companion(&config, "statistics-control.json"),
        ] {
            fs::remove_file(file).unwrap();
        }
        let _ = fs::remove_dir(dir);
    }
}
