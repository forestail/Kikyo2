use std::collections::BTreeMap;

use crate::Timing;

use super::{Location, ReadError, error};

pub(super) const PREFIX: &str = ";@kikyo2";
const MODE: &str = "timing.mode";
const OVERLAP: &str = "timing.overlap_min_percent";
const LEAD: &str = "timing.lead_max_percent";
const SKEW: &str = "timing.max_skew_ms";
const MINIMUM: &str = "timing.min_overlap_ms";
const CONTINUOUS: &str = "character.continuous";
const REPEAT_ASSIGNED: &str = "character.repeat_assigned";
const REPEAT_UNASSIGNED: &str = "character.repeat_unassigned";

/// Partial recognition settings stored in a .kky file.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProfileOptions {
    pub timing: Option<Timing>,
    pub continuous: Option<bool>,
    pub repeat_assigned: Option<bool>,
    pub repeat_unassigned: Option<bool>,
    pub thumbs: Vec<ThumbOption>,
}

impl ProfileOptions {
    /// Parse the same fields as a .kky v1 profile from a settings container
    /// that supplies its own syntax and source positions.
    pub fn from_entries<'a>(
        entries: impl IntoIterator<Item = (&'a str, &'a str, Location)>,
    ) -> Result<Self, ReadError> {
        let mut directives = Directives::default();
        for (key, value, at) in entries {
            directives.setting(key, value, at)?;
        }
        directives.finish()
    }

    /// An explicit thumb slot replaces the whole lower-priority slot.
    pub fn with_overrides(mut self, overrides: &Self) -> Self {
        self.timing = overrides.timing.or(self.timing);
        self.continuous = overrides.continuous.or(self.continuous);
        self.repeat_assigned = overrides.repeat_assigned.or(self.repeat_assigned);
        self.repeat_unassigned = overrides.repeat_unassigned.or(self.repeat_unassigned);
        self.thumbs
            .retain(|base| !overrides.thumbs.iter().any(|entry| entry.slot == base.slot));
        self.thumbs.extend(overrides.thumbs.iter().cloned());
        self
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ThumbOption {
    pub slot: &'static str,
    pub key: String,
    pub mode: ThumbMode,
    pub tap: ThumbTap,
    pub repeat: bool,
    pub at: Location,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ThumbMode {
    Held,
    Prefix,
    Chord,
    Continuous,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThumbTap {
    None,
    Native,
    Space,
}

#[derive(Default)]
pub(super) struct Directives<'a> {
    version: Option<Location>,
    entries: BTreeMap<&'a str, (&'a str, Location)>,
}

impl<'a> Directives<'a> {
    pub(super) fn push(&mut self, rest: &'a str, at: Location) -> Result<(), ReadError> {
        let invalid = |message: &str| error(at.line, at.column, message);
        if !rest.starts_with([' ', '\t']) {
            return Err(invalid("expected a space or tab after ;@kikyo2"));
        }
        let (key, value) = rest
            .split_once('=')
            .ok_or_else(|| invalid("expected key=value"))?;
        let key = key.trim();
        let value = value.trim();
        let location = Location {
            line: at.line,
            column: at.column + PREFIX.len() + rest.len() - rest.trim_start().len(),
        };
        if key == "version" {
            if self.version.is_some() {
                return Err(error(location.line, location.column, "duplicate version"));
            }
            if value != "1" {
                return Err(error(
                    location.line,
                    location.column,
                    "unsupported Kikyo2 profile version",
                ));
            }
            self.version = Some(location);
            return Ok(());
        }
        if self.version.is_none() {
            return Err(error(
                location.line,
                location.column,
                "the first Kikyo2 directive must set version=1",
            ));
        }
        self.setting(key, value, location)
    }

    fn setting(
        &mut self,
        key: &'a str,
        value: &'a str,
        location: Location,
    ) -> Result<(), ReadError> {
        let thumb = key
            .strip_prefix("thumb.")
            .and_then(|rest| rest.split_once('.'))
            .is_some_and(|(slot, field)| {
                matches!(slot, "left" | "right" | "ext1" | "ext2")
                    && matches!(field, "key" | "mode" | "tap" | "repeat")
            });
        if !thumb
            && !matches!(
                key,
                MODE | OVERLAP
                    | LEAD
                    | SKEW
                    | MINIMUM
                    | CONTINUOUS
                    | REPEAT_ASSIGNED
                    | REPEAT_UNASSIGNED
            )
        {
            return Err(error(
                location.line,
                location.column,
                format!("unsupported Kikyo2 setting '{key}'"),
            ));
        }
        if self.entries.insert(key, (value, location)).is_some() {
            return Err(error(
                location.line,
                location.column,
                format!("duplicate setting '{key}'"),
            ));
        }
        Ok(())
    }

    fn boolean(&self, key: &str) -> Result<Option<bool>, ReadError> {
        self.entries
            .get(key)
            .map(|&(value, at)| match value {
                "true" => Ok(true),
                "false" => Ok(false),
                _ => Err(error(
                    at.line,
                    at.column,
                    format!("'{key}' must be true or false"),
                )),
            })
            .transpose()
    }

    fn thumbs(&self) -> Result<Vec<ThumbOption>, ReadError> {
        let mut thumbs = Vec::new();
        for slot in ["left", "right", "ext1", "ext2"] {
            let get = |field| {
                self.entries
                    .get(format!("thumb.{slot}.{field}").as_str())
                    .copied()
            };
            let fields = [get("mode"), get("tap"), get("repeat")];
            let Some((key, at)) = get("key") else {
                if let Some((_, at)) = fields.into_iter().flatten().min_by_key(|(_, at)| at.line) {
                    return Err(error(
                        at.line,
                        at.column,
                        format!("thumb.{slot}.key is required"),
                    ));
                }
                continue;
            };
            let mode = if key == "none" {
                if let Some((_, at)) = fields.into_iter().flatten().min_by_key(|(_, at)| at.line) {
                    return Err(error(
                        at.line,
                        at.column,
                        "a disabled thumb slot must only specify its key",
                    ));
                }
                ThumbMode::Held
            } else {
                let (mode, mode_at) = get("mode").ok_or_else(|| {
                    error(at.line, at.column, format!("thumb.{slot}.mode is required"))
                })?;
                match mode {
                    "held" => ThumbMode::Held,
                    "prefix" => ThumbMode::Prefix,
                    "chord" => ThumbMode::Chord,
                    "continuous" => ThumbMode::Continuous,
                    _ => {
                        return Err(error(
                            mode_at.line,
                            mode_at.column,
                            "thumb mode must be continuous, chord, prefix or legacy held",
                        ));
                    }
                }
            };
            let tap = match get("tap") {
                None | Some(("none", _)) => ThumbTap::None,
                Some(("native", _)) => ThumbTap::Native,
                Some(("space", _)) => ThumbTap::Space,
                Some((_, at)) => {
                    return Err(error(
                        at.line,
                        at.column,
                        "thumb tap must be none, native or space",
                    ));
                }
            };
            let repeat = self
                .boolean(&format!("thumb.{slot}.repeat"))?
                .unwrap_or(false);
            if mode == ThumbMode::Prefix && (tap != ThumbTap::None || repeat) {
                let (_, at) = if tap != ThumbTap::None {
                    get("tap")
                } else {
                    get("repeat")
                }
                .unwrap();
                return Err(error(
                    at.line,
                    at.column,
                    "prefix does not support a tap output or repeat",
                ));
            }
            if repeat && tap == ThumbTap::None {
                let (_, at) = get("repeat").unwrap();
                return Err(error(
                    at.line,
                    at.column,
                    "thumb repeat requires a tap action",
                ));
            }
            thumbs.push(ThumbOption {
                slot,
                key: key.to_owned(),
                mode,
                tap,
                repeat,
                at,
            });
        }
        Ok(thumbs)
    }

    pub(super) fn finish(self) -> Result<ProfileOptions, ReadError> {
        Ok(ProfileOptions {
            timing: self.timing()?,
            continuous: self.boolean(CONTINUOUS)?,
            repeat_assigned: self.boolean(REPEAT_ASSIGNED)?,
            repeat_unassigned: self.boolean(REPEAT_UNASSIGNED)?,
            thumbs: self.thumbs()?,
        })
    }

    fn timing(&self) -> Result<Option<Timing>, ReadError> {
        let timing_fields = [OVERLAP, LEAD, SKEW, MINIMUM];
        let Some(&(mode, at)) = self.entries.get(MODE) else {
            if let Some((_, at)) = timing_fields
                .iter()
                .filter_map(|key| self.entries.get(key))
                .min_by_key(|(_, at)| at.line)
            {
                return Err(error(
                    at.line,
                    at.column,
                    "timing.mode is required when specifying a threshold",
                ));
            }
            return Ok(None);
        };

        let required: &[&str] = match mode {
            "overlap" => &[OVERLAP],
            "lead" => &[LEAD],
            "fixed" => &[SKEW, MINIMUM],
            _ => {
                return Err(error(
                    at.line,
                    at.column,
                    "timing.mode must be overlap, lead or fixed",
                ));
            }
        };
        for key in timing_fields {
            if let Some((_, at)) = self.entries.get(key)
                && !required.contains(&key)
            {
                return Err(error(
                    at.line,
                    at.column,
                    format!("'{key}' cannot be used with {mode}"),
                ));
            }
        }
        let number = |key: &str| {
            let &(value, location) = self.entries.get(key).ok_or_else(|| {
                error(
                    at.line,
                    at.column,
                    format!("'{key}' is required for {mode}"),
                )
            })?;
            value
                .parse::<u64>()
                .ok()
                .filter(|_| value.bytes().all(|byte| byte.is_ascii_digit()))
                .ok_or_else(|| {
                    error(
                        location.line,
                        location.column,
                        format!("'{key}' must be an unsigned integer"),
                    )
                })
                .map(|number| (number, location))
        };
        let percent = |key| {
            let (value, at) = number(key)?;
            if value <= 100 {
                Ok(value as u8)
            } else {
                Err(error(
                    at.line,
                    at.column,
                    format!("'{key}' must be between 0 and 100"),
                ))
            }
        };
        let micros = |key, minimum| {
            let (value, at) = number(key)?;
            value
                .checked_mul(1000)
                .filter(|_| value >= minimum)
                .ok_or_else(|| {
                    error(
                        at.line,
                        at.column,
                        format!("'{key}' is outside the supported millisecond range"),
                    )
                })
        };
        let timing = match mode {
            "overlap" => Timing::Overlap {
                minimum_percent: percent(OVERLAP)?,
            },
            "lead" => Timing::Lead {
                maximum_percent: percent(LEAD)?,
            },
            _ => Timing::Fixed {
                max_skew: micros(SKEW, 0)?,
                min_overlap: micros(MINIMUM, 1)?,
            },
        };
        Ok(Some(timing))
    }
}
