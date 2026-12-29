//! Branching at markers: a marker may jump, loop until released, or wait for a
//! choice.
//!
//! A playing sequence acts on a marker when its playhead reaches it. A target
//! is named by marker name, so it survives sub-sequences and copying.
//!
//! **Skipping** does not wait: it walks the *default path* from where the
//! playhead is. A jump is followed, a loop counts as released, a choice takes
//! its default option. A marker is followed once, so a cycle ends.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{Id, Marker, Sequence, Tick};

/// What a playing sequence does when it reaches a marker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MarkerAction {
    /// Go to the marker named `to`.
    Jump { to: String },
    /// Go to the marker named `to` until `sequence::release` is called, then
    /// play on.
    Loop { to: String },
    /// Hold here until `sequence::choose` picks an option. `default` is the
    /// option a skip takes.
    Choice {
        options: Vec<ChoiceOption>,
        #[serde(default)]
        default: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChoiceOption {
    pub label: String,
    /// The marker to go to; empty to play on.
    #[serde(default)]
    pub to: String,
}

impl MarkerAction {
    /// Where the default path goes from here; `None` to play on.
    pub fn default_target(&self) -> Option<&str> {
        let to = match self {
            Self::Jump { to } => to,
            Self::Loop { .. } => return None,
            Self::Choice { options, default } => {
                &options.get(*default).or_else(|| options.first())?.to
            }
        };
        (!to.is_empty()).then_some(to.as_str())
    }
}

impl Sequence {
    pub fn marker(&self, id: Id) -> Option<&Marker> {
        self.markers.iter().find(|m| m.id == id)
    }

    /// The time of the first marker named `name`.
    pub fn marker_time(&self, name: &str) -> Option<Tick> {
        self.markers.iter().find(|m| m.name == name).map(|m| m.t)
    }

    /// The first marker with an action in `(after, through]`.
    pub fn next_action(&self, after: Tick, through: Tick) -> Option<&Marker> {
        self.markers
            .iter()
            .find(|m| m.t > after && m.t <= through && m.action.is_some())
    }

    pub fn set_marker_action(&mut self, id: Id, action: Option<MarkerAction>) {
        if let Some(marker) = self.markers.iter_mut().find(|m| m.id == id) {
            marker.action = action;
        }
    }

    /// Rename a marker, and the targets that name it.
    pub fn rename_marker(&mut self, id: Id, name: &str) {
        let name = name.trim();
        let Some(old) = self.marker(id).map(|m| m.name.clone()) else {
            return;
        };
        if name.is_empty() || name == old {
            return;
        }
        // Targets follow only when the old name was this marker's alone.
        let shared = self.markers.iter().filter(|m| m.name == old).count() > 1;
        for marker in &mut self.markers {
            if marker.id == id {
                marker.name = name.to_owned();
            }
            if shared {
                continue;
            }
            match &mut marker.action {
                Some(MarkerAction::Jump { to } | MarkerAction::Loop { to }) if *to == old => {
                    *to = name.to_owned();
                }
                Some(MarkerAction::Choice { options, .. }) => {
                    for option in options.iter_mut().filter(|o| o.to == old) {
                        option.to = name.to_owned();
                    }
                }
                _ => {}
            }
        }
    }

    pub fn remove_markers(&mut self, ids: &BTreeSet<Id>) {
        self.markers.retain(|m| !ids.contains(&m.id));
    }

    pub fn move_marker(&mut self, id: Id, t: Tick) {
        let t = t.clamp(0, self.duration);
        if let Some(marker) = self.markers.iter_mut().find(|m| m.id == id) {
            marker.t = t;
        }
        self.markers.sort_by_key(|m| m.t);
    }

    /// The stretches `(after, through]` the default path plays from `from` to
    /// the end, in order and without overlap: nothing in them plays twice.
    pub fn default_path(&self, from: Tick) -> Vec<(Tick, Tick)> {
        let mut segments = Vec::new();
        let mut followed = BTreeSet::new();
        let mut at = from;
        while at < self.duration {
            let Some(marker) = self.next_action(at, self.duration) else {
                segments.push((at, self.duration));
                break;
            };
            segments.push((at, marker.t));
            at = marker.t;
            let target = marker
                .action
                .as_ref()
                .and_then(MarkerAction::default_target)
                .and_then(|name| self.marker_time(name));
            if let Some(target) = target {
                if followed.insert(marker.id) {
                    at = target - 1;
                }
            }
        }
        disjoint(segments)
    }
}

/// `segments` in order, each without what an earlier one covers.
fn disjoint(segments: Vec<(Tick, Tick)>) -> Vec<(Tick, Tick)> {
    let mut out: Vec<(Tick, Tick)> = Vec::new();
    for segment in segments {
        let mut pieces = vec![segment];
        for &(a, b) in &out {
            pieces = pieces
                .into_iter()
                .flat_map(|(from, to)| [(from, to.min(a)), (from.max(b), to)])
                .filter(|(from, to)| from < to)
                .collect();
            pieces.dedup();
        }
        out.extend(pieces);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TICKS_PER_SECOND;

    const S: Tick = TICKS_PER_SECOND;

    fn marked() -> (Sequence, [Id; 4]) {
        let mut seq = Sequence::new("t");
        let ids = [
            seq.add_marker(S, "start"),
            seq.add_marker(3 * S, "ask"),
            seq.add_marker(5 * S, "left"),
            seq.add_marker(7 * S, "right"),
        ];
        (seq, ids)
    }

    #[test]
    fn a_skip_takes_the_default_option_and_never_loops_forever() {
        let (mut seq, [_, ask, left, _]) = marked();
        seq.set_marker_action(
            ask,
            Some(MarkerAction::Choice {
                options: vec![
                    ChoiceOption {
                        label: "Left".into(),
                        to: "left".into(),
                    },
                    ChoiceOption {
                        label: "Right".into(),
                        to: "right".into(),
                    },
                ],
                default: 1,
            }),
        );
        assert_eq!(
            seq.default_path(-1),
            [(-1, 3 * S), (7 * S - 1, seq.duration)]
        );
        // A jump back to before the choice is followed once.
        seq.set_marker_action(left, Some(MarkerAction::Jump { to: "start".into() }));
        seq.set_marker_action(ask, Some(MarkerAction::Jump { to: "left".into() }));
        let path = seq.default_path(-1);
        assert_eq!(
            path,
            [
                (-1, 3 * S),
                (5 * S - 1, 5 * S),
                (3 * S, 5 * S - 1),
                (5 * S, seq.duration),
            ]
        );
    }

    #[test]
    fn a_loop_counts_as_released_and_renaming_follows() {
        let (mut seq, [start, ask, ..]) = marked();
        seq.set_marker_action(ask, Some(MarkerAction::Loop { to: "start".into() }));
        assert_eq!(seq.default_path(-1), [(-1, 3 * S), (3 * S, seq.duration)]);
        seq.rename_marker(start, "intro");
        assert_eq!(
            seq.marker(ask).unwrap().action,
            Some(MarkerAction::Loop { to: "intro".into() })
        );
        let loaded = Sequence::from_json(seq.to_json().unwrap().as_bytes()).unwrap();
        assert_eq!(loaded, seq);
    }
}
