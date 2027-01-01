//! The part of a long sequence one answer holds.
//!
//! An answer lists at most [`PART`] keys (property keys, event keys, clips and
//! subtitle lines, counted together) and as many level objects or selected ids.
//! `offset` skips what earlier answers listed.

use std::collections::BTreeSet;

use sequencer_format::{seconds_to_ticks, Id, Sequence, Tick, Track};
use serde_json::{json, Value as Json};

use crate::selection::Selection;

/// How many of one list an answer holds.
pub(super) const PART: usize = 500;

/// Which tracks, times and items an answer lists, and what it has passed over.
pub(super) struct Part {
    tracks: Option<BTreeSet<Id>>,
    bindings: Option<BTreeSet<Id>>,
    from: Tick,
    to: Tick,
    offset: usize,
    /// Keys, clips and lines that matched so far.
    seen: usize,
    /// Whether something that matched is past this part.
    more: bool,
}

/// `offset`, from the start without one.
pub(super) fn offset(args: &Json) -> Result<usize, String> {
    match args.get("offset") {
        None | Some(Json::Null) => Ok(0),
        Some(value) => value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| "`offset` is a whole number, 0 or more".into()),
    }
}

/// The ids of `name`, every one of which `has` must know.
fn known(
    args: &Json,
    name: &str,
    what: &str,
    has: impl Fn(Id) -> bool,
) -> Result<Option<BTreeSet<Id>>, String> {
    let list = match args.get(name) {
        None | Some(Json::Null) => return Ok(None),
        Some(value) => value
            .as_array()
            .ok_or_else(|| format!("`{name}` is a list of ids"))?,
    };
    list.iter()
        .map(|value| {
            let id = value
                .as_u64()
                .and_then(|n| Id::try_from(n).ok())
                .ok_or_else(|| format!("`{name}` is a list of ids"))?;
            if has(id) {
                Ok(id)
            } else {
                Err(format!("no {what} {id}"))
            }
        })
        .collect::<Result<_, _>>()
        .map(Some)
}

fn time(args: &Json, name: &str) -> Result<Option<Tick>, String> {
    match args.get(name) {
        None | Some(Json::Null) => Ok(None),
        Some(value) => value
            .as_f64()
            .filter(|n| n.is_finite())
            .map(|n| Some(seconds_to_ticks(n)))
            .ok_or_else(|| format!("`{name}` is a time in seconds")),
    }
}

impl Part {
    /// What `tracks` or `bindings`, `from`, `to` and `offset` ask for.
    pub(super) fn of(args: &Json, sequence: &Sequence) -> Result<Self, String> {
        let tracks = known(args, "tracks", "track", |id| sequence.track(id).is_some())?;
        let bindings = known(args, "bindings", "object or role", |id| {
            sequence.binding(id).is_some()
        })?;
        if tracks.is_some() && bindings.is_some() {
            return Err("pass `tracks` or `bindings`, not both".into());
        }
        let from = time(args, "from")?.unwrap_or(Tick::MIN);
        let to = time(args, "to")?.unwrap_or(Tick::MAX);
        if from > to {
            return Err("`from` is after `to`".into());
        }
        Ok(Self {
            tracks,
            bindings,
            from,
            to,
            offset: offset(args)?,
            seen: 0,
            more: false,
        })
    }

    /// Whether the answer lists `track`.
    pub(super) fn shows(&self, track: &Track) -> bool {
        match (&self.tracks, &self.bindings) {
            (Some(tracks), _) => tracks.contains(&track.id),
            (None, Some(bindings)) => bindings.contains(&track.binding),
            (None, None) => true,
        }
    }

    /// Whether the answer lists the object or role `id`.
    pub(super) fn shows_binding(&self, sequence: &Sequence, id: Id) -> bool {
        match (&self.tracks, &self.bindings) {
            (Some(_), _) => sequence
                .tracks
                .iter()
                .any(|t| t.binding == id && self.shows(t)),
            (None, Some(bindings)) => bindings.contains(&id),
            (None, None) => true,
        }
    }

    /// Whether `tracks` named what to list.
    pub(super) fn names_tracks(&self) -> bool {
        self.tracks.is_some()
    }

    /// Count a match and say whether it is in this part.
    fn count(&mut self) -> bool {
        let at = self.seen;
        self.seen += 1;
        let end = self.offset.saturating_add(PART);
        self.more |= at >= end;
        at >= self.offset && at < end
    }

    /// Whether the key at `t` is listed.
    pub(super) fn key(&mut self, t: Tick) -> bool {
        t >= self.from && t <= self.to && self.count()
    }

    /// Whether the clip or line over `start` for `length` is listed: any of it
    /// between `from` and `to` will do.
    pub(super) fn span(&mut self, start: Tick, length: Tick) -> bool {
        start <= self.to && start.saturating_add(length) > self.from && self.count()
    }

    /// The level objects of this part, from all of `objects`.
    pub(super) fn objects(&mut self, objects: Vec<Json>, out: &mut Json) {
        let all = objects.len();
        self.more |= all > self.offset.saturating_add(PART);
        let listed: Vec<Json> = objects.into_iter().skip(self.offset).take(PART).collect();
        if listed.len() < all {
            out["level_object_count"] = json!(all);
        }
        out["level_objects"] = json!(listed);
    }

    /// Say where the next part starts, when there is one.
    pub(super) fn finish(&self, out: &mut Json) {
        if self.more {
            out["next_offset"] = json!(self.offset.saturating_add(PART));
        }
    }
}

/// The selection's ids; past [`PART`] of them, how many there are and the
/// first ones.
pub(super) fn selection_json(selection: &Selection) -> Json {
    let sets = [
        ("keys", &selection.keys),
        ("tracks", &selection.tracks),
        ("bindings", &selection.bindings),
        ("sections", &selection.sections),
        ("folders", &selection.folders),
    ];
    let all: usize = sets.iter().map(|(_, ids)| ids.len()).sum();
    let mut left = PART;
    let mut out = json!({});
    for (name, ids) in sets {
        let listed: Vec<Id> = ids.iter().copied().take(left).collect();
        left -= listed.len();
        out[name] = json!(listed);
    }
    if all > PART {
        out["count"] = json!(all);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_counts_what_matches() {
        let sequence = Sequence::new("s");
        let mut part = Part::of(&json!({ "offset": 1, "from": 1.0 }), &sequence).unwrap();
        let second = seconds_to_ticks(1.0);
        // Before `from`: not counted.
        assert!(!part.key(0));
        // The first match is skipped by `offset`.
        assert!(!part.key(second));
        assert!(part.key(second));
        // A clip that only ends at `from` is outside.
        assert!(!part.span(0, second));
        assert!(part.span(0, second + 1));
        let mut out = json!({});
        part.finish(&mut out);
        assert_eq!(out, json!({}));
        for _ in 0..PART {
            part.key(second);
        }
        part.finish(&mut out);
        assert_eq!(out["next_offset"], 501);
    }

    #[test]
    fn level_objects_come_in_parts() {
        let sequence = Sequence::new("s");
        let objects: Vec<Json> = (0..PART + 2).map(|i| json!(i)).collect();
        let read = |args: Json, objects: Vec<Json>| {
            let mut part = Part::of(&args, &sequence).unwrap();
            let mut out = json!({});
            part.objects(objects, &mut out);
            part.finish(&mut out);
            out
        };
        let first = read(json!({}), objects.clone());
        assert_eq!(first["level_objects"].as_array().unwrap().len(), PART);
        assert_eq!(first["level_object_count"], 502);
        assert_eq!(first["next_offset"], 500);
        let rest = read(json!({ "offset": 500 }), objects);
        assert_eq!(rest["level_objects"], json!([500, 501]));
        assert!(rest.get("next_offset").is_none());
        let short = read(json!({}), vec![json!(0)]);
        assert_eq!(short, json!({ "level_objects": [0] }));
    }

    #[test]
    fn unknown_ids_and_bad_ranges_are_refused() {
        let sequence = Sequence::new("s");
        for args in [
            json!({ "tracks": [7] }),
            json!({ "bindings": [7] }),
            json!({ "tracks": ["7"] }),
            json!({ "tracks": 7 }),
            json!({ "tracks": [], "bindings": [] }),
            json!({ "from": 2.0, "to": 1.0 }),
            json!({ "from": "2" }),
            json!({ "offset": -1 }),
        ] {
            assert!(Part::of(&args, &sequence).is_err(), "{args}");
        }
    }

    #[test]
    fn a_long_selection_is_its_count_and_the_first_ids() {
        let short = Selection {
            keys: [1, 2].into(),
            ..Selection::default()
        };
        assert_eq!(
            selection_json(&short),
            json!({ "keys": [1, 2], "tracks": [], "bindings": [], "sections": [], "folders": [] })
        );
        let long = Selection {
            keys: (1..=499).collect(),
            tracks: [600, 601].into(),
            folders: [700].into(),
            ..Selection::default()
        };
        let out = selection_json(&long);
        assert_eq!(out["count"], 502);
        assert_eq!(out["keys"].as_array().unwrap().len(), 499);
        assert_eq!(out["tracks"], json!([600]));
        assert_eq!(out["folders"], json!([]));
    }
}
