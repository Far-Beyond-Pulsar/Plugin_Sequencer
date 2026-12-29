//! Sub-sequences as clips of the timeline: where one plays, which part of its
//! file, how fast, and which take.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{Id, Sequence, Tick, EXTENSION};

/// The slowest and fastest a sub-sequence plays.
pub const RATE_RANGE: (f64, f64) = (0.05, 20.0);

/// A sequence file played inside another. A time `c` of the file plays at
/// `start + (c - offset) / rate` of the sequence holding it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubSequence {
    pub id: Id,
    /// The file playing, a project path: the active take.
    pub path: String,
    pub start: Tick,
    /// How long it plays; `None` for the rest of the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<Tick>,
    /// Where in the file it starts.
    #[serde(default)]
    pub offset: Tick,
    #[serde(default = "unit_rate")]
    pub rate: f64,
    /// The alternative files, the active one among them; empty while there is
    /// only one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<String>,
}

fn unit_rate() -> f64 {
    1.0
}

impl SubSequence {
    pub fn new(id: Id, path: impl Into<String>, start: Tick) -> Self {
        Self {
            id,
            path: path.into(),
            start,
            length: None,
            offset: 0,
            rate: 1.0,
            takes: Vec::new(),
        }
    }

    pub fn rate(&self) -> f64 {
        if self.rate.is_finite() {
            self.rate.clamp(RATE_RANGE.0, RATE_RANGE.1)
        } else {
            1.0
        }
    }

    /// How much of the holding sequence the rest of a file `duration` long
    /// fills from the offset.
    fn rest(&self, duration: Tick) -> Tick {
        ((duration - self.offset).max(0) as f64 / self.rate()).round() as Tick
    }

    /// How long it plays, its file being `duration` long.
    pub fn length(&self, duration: Tick) -> Tick {
        let rest = self.rest(duration);
        self.length.map_or(rest, |length| length.clamp(0, rest))
    }

    /// The takes there are, the active one included.
    pub fn take_list(&self) -> Vec<&str> {
        if self.takes.is_empty() {
            vec![&self.path]
        } else {
            self.takes.iter().map(String::as_str).collect()
        }
    }

    /// The active take's number, from 1.
    pub fn take_number(&self) -> usize {
        self.takes
            .iter()
            .position(|t| *t == self.path)
            .map_or(1, |i| i + 1)
    }
}

/// A free path for a new take of the file at `path`: `name_take2.sequence`
/// and on.
pub fn next_take_path(path: &str, taken: impl Fn(&str) -> bool) -> String {
    let suffix = format!(".{EXTENSION}");
    let stem = path.strip_suffix(&suffix).unwrap_or(path);
    let stem = match stem.rsplit_once("_take") {
        Some((base, number)) if number.parse::<u32>().is_ok() => base,
        _ => stem,
    };
    (2..)
        .map(|n| format!("{stem}_take{n}{suffix}"))
        .find(|candidate| !taken(candidate))
        .expect("there is a free number")
}

impl Sequence {
    pub fn subsequence(&self, id: Id) -> Option<&SubSequence> {
        self.subsequences.iter().find(|s| s.id == id)
    }

    fn subsequence_mut(&mut self, id: Id) -> Option<&mut SubSequence> {
        self.subsequences.iter_mut().find(|s| s.id == id)
    }

    pub fn add_subsequence(&mut self, path: impl Into<String>, start: Tick) -> Id {
        let id = self.alloc_id();
        let start = start.clamp(0, self.duration - 1);
        self.subsequences.push(SubSequence::new(id, path, start));
        id
    }

    pub fn remove_subsequences(&mut self, ids: &BTreeSet<Id>) {
        self.subsequences.retain(|s| !ids.contains(&s.id));
    }

    pub fn move_subsequence(&mut self, id: Id, start: Tick) {
        let last = self.duration - 1;
        if let Some(sub) = self.subsequence_mut(id) {
            sub.start = start.clamp(0, last);
        }
    }

    /// Move the left edge to `to`, keeping the content where it is: the
    /// offset into the file follows. `duration` is the file's.
    pub fn trim_subsequence_start(&mut self, id: Id, to: Tick, duration: Tick) {
        let frame = self.ticks_per_frame();
        let Some(sub) = self.subsequence_mut(id) else {
            return;
        };
        let rate = sub.rate();
        let end = sub.start + sub.length(duration);
        let earliest = (sub.start - (sub.offset as f64 / rate).floor() as Tick).max(0);
        let to = to.clamp(earliest, (end - frame).max(earliest));
        sub.offset = (sub.offset + ((to - sub.start) as f64 * rate).round() as Tick).max(0);
        sub.start = to;
        if sub.length.is_some() {
            sub.length = Some(end - to);
        }
    }

    /// Move the right edge to `to`, at most to the end of the file.
    pub fn trim_subsequence_end(&mut self, id: Id, to: Tick, duration: Tick) {
        let frame = self.ticks_per_frame();
        let Some(sub) = self.subsequence_mut(id) else {
            return;
        };
        let rest = sub.rest(duration);
        let length = (to - sub.start).clamp(frame.min(rest), rest);
        sub.length = (length < rest).then_some(length);
    }

    /// Play `rate` times as fast, showing the same part of the file.
    pub fn set_subsequence_rate(&mut self, id: Id, rate: f64) {
        let Some(sub) = self.subsequence_mut(id) else {
            return;
        };
        let old = sub.rate();
        sub.rate = rate;
        sub.rate = sub.rate();
        sub.length = sub
            .length
            .map(|length| (length as f64 * old / sub.rate).round() as Tick);
    }

    /// Add `path` as a take and play it.
    pub fn add_take(&mut self, id: Id, path: impl Into<String>) {
        let path = path.into();
        if let Some(sub) = self.subsequence_mut(id) {
            if sub.takes.is_empty() {
                sub.takes.push(sub.path.clone());
            }
            if !sub.takes.contains(&path) {
                sub.takes.push(path.clone());
            }
            sub.path = path;
        }
    }

    /// Play the take at `path`, if it is one.
    pub fn switch_take(&mut self, id: Id, path: &str) {
        if let Some(sub) = self.subsequence_mut(id) {
            if sub.takes.iter().any(|t| t == path) {
                sub.path = path.to_owned();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TICKS_PER_SECOND;

    const S: Tick = TICKS_PER_SECOND;

    fn one() -> (Sequence, Id) {
        let mut seq = Sequence::new("t");
        let id = seq.add_subsequence("a.sequence", 2 * S);
        (seq, id)
    }

    #[test]
    fn trimming_keeps_the_content_in_place_and_stays_inside_the_file() {
        let (mut seq, id) = one();
        let file = 4 * S;
        seq.trim_subsequence_start(id, 3 * S, file);
        let sub = seq.subsequence(id).unwrap().clone();
        assert_eq!((sub.start, sub.offset, sub.length(file)), (3 * S, S, 3 * S));
        // No further back than the file's start.
        seq.trim_subsequence_start(id, 0, file);
        assert_eq!(seq.subsequence(id).unwrap().start, 2 * S);
        seq.trim_subsequence_end(id, 4 * S, file);
        assert_eq!(seq.subsequence(id).unwrap().length, Some(2 * S));
        seq.trim_subsequence_end(id, 100 * S, file);
        assert_eq!(seq.subsequence(id).unwrap().length, None);
    }

    #[test]
    fn a_new_rate_shows_the_same_part_of_the_file() {
        let (mut seq, id) = one();
        let file = 4 * S;
        seq.trim_subsequence_end(id, 4 * S, file);
        seq.set_subsequence_rate(id, 2.0);
        assert_eq!(seq.subsequence(id).unwrap().length(file), S);
        seq.set_subsequence_rate(id, 0.0);
        assert_eq!(seq.subsequence(id).unwrap().rate, RATE_RANGE.0);
    }

    #[test]
    fn takes_are_numbered_added_and_switched() {
        let (mut seq, id) = one();
        assert_eq!(seq.subsequence(id).unwrap().take_list(), ["a.sequence"]);
        let second = next_take_path("a.sequence", |_| false);
        assert_eq!(second, "a_take2.sequence");
        assert_eq!(
            next_take_path(&second, |p| p == "a_take2.sequence"),
            "a_take3.sequence"
        );
        seq.add_take(id, second.clone());
        let sub = seq.subsequence(id).unwrap();
        assert_eq!((sub.path.as_str(), sub.take_number()), (second.as_str(), 2));
        seq.switch_take(id, "a.sequence");
        assert_eq!(seq.subsequence(id).unwrap().take_number(), 1);
        seq.switch_take(id, "unknown");
        assert_eq!(seq.subsequence(id).unwrap().path, "a.sequence");
        let loaded = Sequence::from_json(seq.to_json().unwrap().as_bytes()).unwrap();
        assert_eq!(loaded, seq);
    }
}
