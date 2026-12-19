use std::collections::BTreeMap;

use crate::{CandidateRejection, Definition, Press, PressId, State, Time};

/// Ratio thresholds are integer percentages. Fixed timing uses microseconds.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Timing {
    Overlap { minimum_percent: u8 },
    Lead { maximum_percent: u8 },
    Fixed { max_skew: Time, min_overlap: Time },
}

pub(crate) enum Status {
    Rejected(CandidateRejection),
    Waiting(Option<Time>),
    Ready,
}

impl Timing {
    pub(crate) fn evaluate<A>(
        self,
        now: Time,
        ids: &[PressId],
        presses: &BTreeMap<PressId, Press>,
        missing: bool,
        rule: &Definition<A>,
    ) -> Status {
        if rule.keys.len() == 1 {
            return Status::Ready;
        }

        let mut first = (Time::MAX, PressId::MAX);
        let mut last = (0, 0);
        let mut common_start = 0;
        let mut common_end = None;
        for &id in ids {
            let press = &presses[&id];
            common_start = common_start.max(press.down);
            if press.state != State::Continuous {
                first = first.min((press.down, id));
                last = last.max((press.down, id));
            }
            if let Some(up) = press.up {
                common_end = Some(common_end.map_or(up, |end: Time| end.min(up)));
            }
        }
        let skew = last.0 - first.0;
        if common_end.is_some_and(|end| end <= common_start) {
            return Status::Rejected(CandidateRejection::NoOverlap);
        }
        if missing {
            if common_end.is_some() {
                return Status::Rejected(CandidateRejection::ReleasedBeforeCompletion);
            }
            return match self {
                Self::Fixed { max_skew, .. } => {
                    let close = first.0.saturating_add(max_skew);
                    if now > close {
                        Status::Rejected(CandidateRejection::PressWindow)
                    } else {
                        Status::Waiting(close.checked_add(1))
                    }
                }
                _ => Status::Waiting(None),
            };
        }

        match self {
            Self::Fixed {
                max_skew,
                min_overlap,
            } => {
                if skew > max_skew {
                    return Status::Rejected(CandidateRejection::PressWindow);
                }
                let Some(ready) = common_start.checked_add(min_overlap.max(1)) else {
                    return Status::Rejected(CandidateRejection::ClockLimit);
                };
                if common_end.is_some_and(|end| end < ready) {
                    Status::Rejected(CandidateRejection::MinimumOverlap)
                } else if now >= ready {
                    Status::Ready
                } else {
                    Status::Waiting(Some(ready))
                }
            }
            _ if first == last => {
                // Reused shifts are held layers. Require actual overlap with
                // the new press, even when events share a timestamp.
                match common_start.checked_add(1) {
                    Some(ready) if now < ready => Status::Waiting(Some(ready)),
                    Some(_) => Status::Ready,
                    None => Status::Rejected(CandidateRejection::ClockLimit),
                }
            }
            Self::Overlap { minimum_percent } => {
                let later = &presses[&last.1];
                let duration = match later.up {
                    Some(up) => up - later.down,
                    None if rule.continuous_thumb == Some(later.key) => {
                        let Some(end) = common_end else {
                            return Status::Waiting(None);
                        };
                        // Use the target's interval at release so a late thumb still has
                        // to overlap enough of the target to become a reusable shift.
                        let target_down = ids
                            .iter()
                            .map(|id| &presses[id])
                            .filter(|press| {
                                press.key != later.key && press.state != State::Continuous
                            })
                            .map(|press| press.down)
                            .max()
                            .unwrap_or(first.0);
                        end - target_down
                    }
                    None => return Status::Waiting(None),
                };
                let overlap = common_end.unwrap() - common_start;
                compare(overlap, duration, |part, total| {
                    part >= total * u128::from(minimum_percent)
                })
            }
            Self::Lead { maximum_percent } => {
                let lead = &presses[&first.1];
                let thumb_cutoff = common_end
                    .filter(|_| lead.up.is_none() && rule.continuous_thumb == Some(lead.key));
                let Some(end) = lead
                    .up
                    .into_iter()
                    .chain(presses[&last.1].next_down)
                    .chain(thumb_cutoff)
                    .min()
                else {
                    return Status::Waiting(None);
                };
                if end <= last.0 {
                    return Status::Rejected(CandidateRejection::NoOverlap);
                }
                if now == common_start {
                    return match common_start.checked_add(1) {
                        Some(ready) => Status::Waiting(Some(ready)),
                        None => Status::Rejected(CandidateRejection::ClockLimit),
                    };
                }
                compare(skew, end - first.0, |part, total| {
                    part <= total * u128::from(maximum_percent)
                })
            }
        }
    }
}

fn compare(part: Time, total: Time, test: impl FnOnce(u128, u128) -> bool) -> Status {
    if test(u128::from(part) * 100, u128::from(total)) {
        Status::Ready
    } else {
        Status::Rejected(CandidateRejection::Ratio)
    }
}
