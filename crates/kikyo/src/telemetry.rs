use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{
    AtomicU8, AtomicU64,
    Ordering::{Relaxed, SeqCst},
};
use std::sync::mpsc::{self, SyncSender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kikyo_core::{CandidateRejection, CandidateStatus, Context, Diagnostics, Input, Time};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::diagnostic::{Event, Report};

pub(crate) const STATS: u8 = 1;
pub(crate) const TRACE: u8 = 2;
const TRACE_LIMIT: usize = 512;

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Controls {
    enabled: bool,
    clear: u64,
    trace_until: u64,
    trace_id: u64,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    efficiency: Option<EfficiencyCounts>,
    keys: BTreeMap<u16, u64>,
    legacy_keys: BTreeMap<String, u64>,
    start_date: Option<String>,
    last_updated_date: Option<String>,
}

#[derive(Default, Deserialize, Serialize)]
struct EfficiencyCounts {
    physical: u64,
    output: u64,
}

fn is_letter_or_digit_key(key: u16) -> bool {
    matches!(key, 0x02..=0x0b | 0x10..=0x19 | 0x1e..=0x26 | 0x2c..=0x32
        | 0x47..=0x49 | 0x4b..=0x4d | 0x4f..=0x52)
}

pub(crate) fn efficiency_output(key: &kikyo_core::legacy::KeySpec) -> usize {
    use kikyo_core::legacy::KeySpec;
    let is_letter_or_digit = |c: char| c.is_alphabetic() || c.is_numeric();
    match key {
        KeySpec::Char(c) => usize::from(is_letter_or_digit(*c)),
        KeySpec::DirectString(text) => text.chars().filter(|&c| is_letter_or_digit(c)).count(),
        KeySpec::Scancode(scan, extended) => {
            usize::from(!extended && is_letter_or_digit_key(*scan))
        }
        KeySpec::VirtualKey(vk) => {
            usize::from(matches!(vk, 0x30..=0x39 | 0x41..=0x5a | 0x60..=0x69))
        }
        KeySpec::ImeOn | KeySpec::ImeOff => 0,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
    efficiency_output: usize,
    flags: u8,
    commits: Vec<Commit>,
    diagnostics: Diagnostics,
    clear: u64,
}

enum Message {
    Sample(Sample),
    Report(u64, Event),
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct ReportStatus {
    session: u64,
    recording: bool,
    ready: bool,
}

pub(crate) struct TraceTicket {
    pub session: u64,
    in_flight: Arc<AtomicU64>,
}

impl Drop for TraceTicket {
    fn drop(&mut self) {
        self.in_flight.fetch_sub(1, SeqCst);
    }
}

pub(crate) struct Recorder {
    sender: Option<SyncSender<Message>>,
    report_session: Arc<AtomicU64>,
    report_in_flight: Arc<AtomicU64>,
    report_dropped: Arc<AtomicU64>,
    flags: Arc<AtomicU8>,
    dropped: Arc<AtomicU64>,
    clear: Arc<AtomicU64>,
    worker: Option<JoinHandle<()>>,
}

impl Recorder {
    pub fn start(config: &Path) -> io::Result<Self> {
        let config = config.canonicalize()?;
        let (sender, receiver) = mpsc::sync_channel::<Message>(4096);
        let flags = Arc::new(AtomicU8::new(0));
        let dropped = Arc::new(AtomicU64::new(0));
        let worker_flags = flags.clone();
        let worker_dropped = dropped.clone();
        let stats_path = companion(&config, "statistics.json");
        let control_path = companion(&config, "statistics-control.json");
        let report_session = Arc::new(AtomicU64::new(0));
        let report_in_flight = Arc::new(AtomicU64::new(0));
        let report_dropped = Arc::new(AtomicU64::new(0));
        let worker_session = report_session.clone();
        let worker_in_flight = report_in_flight.clone();
        let worker_report_dropped = report_dropped.clone();
        let report_path = companion(&config, "diagnostic.json");
        let status_path = companion(&config, "diagnostic-status.json");
        let trace_path = companion(&config, "keystrokes.json");
        let mut stats: Statistics = read(&stats_path)?;
        let mut controls: Controls = read(&control_path)?;
        let clear = Arc::new(AtomicU64::new(controls.clear));
        let worker_clear = clear.clone();
        let ignore_trace_id = controls.trace_id;
        flags.store(u8::from(controls.enabled) * STATS, Relaxed);
        let worker = thread::Builder::new()
            .name("kikyo-statistics".into())
            .spawn(move || {
                let _ = fs::remove_file(&trace_path);
                let _ = fs::remove_file(&report_path);
                let mut status = ReportStatus::default();
                let mut report: Option<Report> = None;
                let mut report_stopping = false;
                let mut dirty = false;
                let mut trace = VecDeque::with_capacity(TRACE_LIMIT);
                let mut trace_dirty = false;
                let mut next = Instant::now();
                let mut next_stats_flush = Instant::now() + Duration::from_secs(10);
                let mut last_control_stamp: Option<(u64, Option<SystemTime>)> = None;
                loop {
                    let now = Instant::now();
                    if now >= next {
                        let control_stamp = fs::metadata(&control_path)
                            .ok()
                            .map(|m| (m.len(), m.modified().ok()));
                        if control_stamp != last_control_stamp {
                            last_control_stamp = control_stamp;
                            match read::<Controls>(&control_path) {
                                Ok(current) => controls = current,
                                Err(error) => eprintln!("Kikyo2 statistics: {error}"),
                            }
                        }
                        let mut force_stats_flush = false;
                        if controls.clear != stats.cleared {
                            stats.records.clear();
                            stats.cleared = controls.clear;
                            worker_clear.store(controls.clear, Relaxed);
                            dirty = true;
                            force_stats_flush = true;
                        }
                        let requested = controls.trace_id != ignore_trace_id
                            && controls.trace_until > seconds();
                        if let Some(current) = &report
                            && (!requested || current.session != controls.trace_id)
                        {
                            worker_session.store(0, SeqCst);
                            report_stopping = true;
                        }
                        let new_session = report.is_none()
                            && status.session != controls.trace_id
                            && controls.trace_id != ignore_trace_id;
                        if new_session {
                            status = ReportStatus { session: controls.trace_id, recording: requested, ready: false };
                            if requested {
                                let _ = fs::remove_file(&report_path);
                                report = Some(Report::new(controls.trace_id));
                                worker_report_dropped.store(0, Relaxed);
                                worker_session.store(controls.trace_id, SeqCst);
                            }
                        }
                        let tracing = worker_session.load(SeqCst) != 0;
                        let previous = worker_flags.swap(
                            (u8::from(controls.enabled) * STATS) | (u8::from(tracing) * TRACE),
                            Relaxed,
                        );
                        if new_session {
                            flush(&status_path, &status);
                        }
                        if tracing && previous & TRACE == 0 {
                            trace.clear();
                            trace_dirty = true;
                        }
                        if dirty && (force_stats_flush || trace_dirty || now >= next_stats_flush) {
                            dirty = !flush(&stats_path, &stats);
                            next_stats_flush = now + Duration::from_secs(10);
                        }
                        if trace_dirty {
                            trace_dirty = !flush(&trace_path, &trace);
                        }
                        next = now + Duration::from_millis(500);
                    }
                    match receiver.recv_timeout(next.saturating_duration_since(Instant::now())) {
                        Ok(Message::Sample(sample)) => {
                            dirty |= accumulate(&mut stats, &controls, &sample);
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
                        Ok(Message::Report(session, event)) => {
                            if let Some(current) = &mut report
                                && current.session == session
                            {
                                current.push(event);
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if report_stopping && worker_in_flight.load(SeqCst) == 0
                                && let Some(mut current) = report.take()
                            {
                                // After closing the gate and observing no producers, drain
                                // messages sent between the timeout and that observation.
                                for message in receiver.try_iter().take(4096) {
                                    match message {
                                        Message::Report(session, event) if session == current.session => current.push(event),
                                        Message::Sample(sample) => {
                                            dirty |= accumulate(&mut stats, &controls, &sample);
                                        }
                                        Message::Report(..) => {}
                                    }
                                }
                                finish_report(current, &mut status, &report_path, &status_path, worker_report_dropped.load(Relaxed));
                                report_stopping = false;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                if dirty {
                    flush(&stats_path, &stats);
                }
                let _ = fs::remove_file(trace_path);
                if let Some(mut current) = report {
                    current.ended_with_resident = true;
                    finish_report(current, &mut status, &report_path, &status_path, worker_report_dropped.load(Relaxed));
                }
            })?;
        Ok(Self {
            sender: Some(sender),
            report_session,
            report_in_flight,
            report_dropped,
            flags,
            dropped,
            worker: Some(worker),
            clear,
        })
    }

    pub fn flags(&self) -> u8 {
        self.flags.load(Relaxed)
    }

    pub fn trace_ticket(&self) -> Option<TraceTicket> {
        let session = self.report_session.load(SeqCst);
        if session == 0 {
            return None;
        }
        self.report_in_flight.fetch_add(1, SeqCst);
        let ticket = TraceTicket {
            session,
            in_flight: self.report_in_flight.clone(),
        };
        (self.report_session.load(SeqCst) == session).then_some(ticket)
    }

    pub fn report(&self, ticket: &TraceTicket, event: Event) {
        if let Some(sender) = &self.sender
            && sender
                .try_send(Message::Report(ticket.session, event))
                .is_err()
        {
            self.report_dropped.fetch_add(1, Relaxed);
        }
    }

    pub fn record(
        &self,
        layout: &Arc<str>,
        at: Time,
        input: Input,
        context: Context,
        result: (bool, usize, usize, Vec<Commit>, Diagnostics),
        flags: u8,
    ) {
        let (captured, output, efficiency_output, commits, diagnostics) = result;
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
                    .try_send(Message::Sample(Sample {
                        layout: layout.clone(),
                        at,
                        input,
                        context,
                        captured,
                        output,
                        efficiency_output,
                        flags: (u8::from(collect) * STATS) | (u8::from(trace) * TRACE),
                        commits,
                        diagnostics,
                        clear: self.clear.load(Relaxed),
                    }))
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

fn finish_report(
    mut report: Report,
    status: &mut ReportStatus,
    path: &Path,
    status_path: &Path,
    dropped: u64,
) {
    report.dropped = dropped;
    status.recording = false;
    status.ready = flush(path, &report);
    flush(status_path, status);
}

fn accumulate(stats: &mut Statistics, controls: &Controls, sample: &Sample) -> bool {
    if sample.flags & STATS == 0 || !controls.enabled || sample.clear != stats.cleared {
        return false;
    }
    let record = stats.records.entry(sample.layout.to_string()).or_default();
    let efficiency = record
        .efficiency
        .get_or_insert_with(EfficiencyCounts::default);
    if let Input::Down(key) = sample.input {
        record.physical = record.physical.saturating_add(1);
        let entry = record.keys.entry(key.0).or_default();
        *entry = entry.saturating_add(1);
        efficiency.physical = efficiency
            .physical
            .saturating_add(u64::from(is_letter_or_digit_key(key.0)));
    }
    record.output = record.output.saturating_add(sample.output as u64);
    efficiency.output = efficiency
        .output
        .saturating_add(sample.efficiency_output as u64);
    true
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

const MAX_TELEMETRY_BYTES: u64 = 64 * 1024 * 1024;

fn read<T: for<'a> Deserialize<'a> + Default>(path: &Path) -> io::Result<T> {
    match crate::profile::read_limited(path, MAX_TELEMETRY_BYTES) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error),
    }
}

fn write(path: &Path, value: &impl Serialize) -> io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::AtomicU64;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    let seq = TEMP_SEQ.fetch_add(1, Relaxed);
    let temp = path.with_file_name(format!(
        ".kikyo2-telemetry-{}-{seq}.tmp",
        std::process::id()
    ));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&temp)?;
    let written = file.write_all(&bytes);
    drop(file);
    let result = written.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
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
        "statistics-trace-start" => {
            controls.trace_id = (SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(io::Error::other)?
                .as_millis() as u64)
                .max(controls.trace_id.saturating_add(1));
            controls.trace_until = seconds().saturating_add(60);
        }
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
    let status: ReportStatus = read(&companion(&path, "diagnostic-status.json"))?;
    let current = status.session == controls.trace_id && controls.trace_id != 0;
    let waiting =
        controls.trace_id != 0 && seconds() <= (controls.trace_id / 1000).saturating_add(62);
    Ok(
        json!({"statistics":stats.records, "enabled":controls.enabled,
            "tracing":controls.trace_until > seconds() && (!current || status.recording), "trace":trace, "export":export,
            "diagnosticRecording": current && status.recording,
        "diagnosticRemainingMs": controls.trace_until.saturating_sub(seconds()) * 1000,
            "diagnosticReady": current && status.ready,
            "diagnosticPending": waiting && (!current || status.recording),
            "diagnosticFinished": (current && !status.recording) || (controls.trace_id != 0 && !waiting),
        }),
    )
}

pub(crate) fn diagnostic_report(path: &Path) -> io::Result<Report> {
    let path = path.canonicalize()?;
    let controls: Controls = read(&companion(&path, "statistics-control.json"))?;
    let status: ReportStatus = read(&companion(&path, "diagnostic-status.json"))?;
    if status.recording || !status.ready || status.session != controls.trace_id {
        return Err(io::Error::other(
            "診断を停止し、保存の準備が完了するまでお待ちください。",
        ));
    }
    let report = crate::diagnostic::read(&companion(&path, "diagnostic.json"))?;
    if report.session != status.session {
        return Err(io::Error::other("診断の記録が切り替わりました。"));
    }
    Ok(report)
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
    fn efficiency_counts_letters_and_digits_across_output_forms() {
        use kikyo_core::legacy::KeySpec::*;
        let strokes = [
            Char('a'),
            Char('7'),
            Char('!'),
            Char(' '),
            Scancode(0x1e, false),
            Scancode(0x4f, false),
            Scancode(0x4f, true),
            VirtualKey(0x66),
            VirtualKey(0x0d),
            DirectString("あ２ A9!?\r\n".into()),
            ImeOn,
        ];
        assert_eq!(strokes.iter().map(efficiency_output).sum::<usize>(), 9);
        let old: Counts = serde_json::from_value(json!({
            "physical": 7, "output": 9, "keys": {"28": 7}
        }))
        .unwrap();
        assert!(old.efficiency.is_none());
        assert_eq!(old.keys[&28], 7);
    }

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
            500,
            Input::Down(Key(28)),
            active,
            (true, 1, 0, vec![], Diagnostics::default()),
            STATS,
        );
        recorder.record(
            &name,
            1000,
            Input::Down(Key(30)),
            active,
            (true, 0, 0, vec![], Diagnostics::default()),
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
                1,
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
            (false, 0, 0, vec![], Diagnostics::default()),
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
        assert_eq!(result["statistics"]["新下駄"]["physical"], 2);
        assert_eq!(result["statistics"]["新下駄"]["output"], 3);
        assert_eq!(result["statistics"]["新下駄"]["keys"]["28"], 1);
        assert_eq!(
            result["statistics"]["新下駄"]["efficiency"],
            json!({"physical": 1, "output": 1})
        );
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
            settings(&config, "statistics-read").unwrap()["statistics"]["新下駄"]["efficiency"]["physical"],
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
