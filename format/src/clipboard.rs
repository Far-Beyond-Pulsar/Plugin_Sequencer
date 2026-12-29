//! Copy and paste: a selection as versioned JSON for the system clipboard, and
//! putting one back with fresh ids.
//!
//! Keys and cuts carry times relative to the earliest of them, so they paste at
//! the playhead with their spacing. Whole tracks keep their own times. Objects
//! travel by name and target, so a clip also pastes into another sequence.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{Id, Sequence, Target, Tick, Track, TrackData};

/// What marks clipboard text as a clip.
pub const CLIP_KIND: &str = "pulsar.sequence.clip";
pub const CLIP_VERSION: u32 = 1;

/// The ids of what to copy, one set a kind.
#[derive(Clone, Copy)]
pub struct Picked<'a> {
    pub keys: &'a BTreeSet<Id>,
    pub tracks: &'a BTreeSet<Id>,
    pub bindings: &'a BTreeSet<Id>,
    pub shots: &'a BTreeSet<Id>,
}

/// The object a clipped thing belongs to.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipObject {
    pub name: String,
    pub target: Target,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClipTrack {
    pub object: ClipObject,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub locked: bool,
    /// Its ids are not used.
    pub data: TrackData,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClipShot {
    pub at: Tick,
    pub length: Tick,
    pub camera: ClipObject,
    #[serde(default)]
    pub dissolve: Tick,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Clip {
    pub kind: String,
    pub version: u32,
    /// Objects copied whole.
    pub objects: Vec<ClipObject>,
    pub tracks: Vec<ClipTrack>,
    /// Keys copied on their own, by the track they came from.
    pub keys: Vec<ClipTrack>,
    pub shots: Vec<ClipShot>,
}

/// Where a paste should go when the user has something selected.
#[derive(Clone, Copy)]
pub struct Onto<'a> {
    pub tracks: &'a BTreeSet<Id>,
    pub bindings: &'a BTreeSet<Id>,
}

impl Default for Onto<'_> {
    /// Nothing selected.
    fn default() -> Self {
        static NONE: BTreeSet<Id> = BTreeSet::new();
        Self {
            tracks: &NONE,
            bindings: &NONE,
        }
    }
}

/// What a paste made, to select it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pasted {
    pub keys: BTreeSet<Id>,
    pub tracks: BTreeSet<Id>,
    pub bindings: BTreeSet<Id>,
    pub shots: BTreeSet<Id>,
}

impl Pasted {
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
            && self.tracks.is_empty()
            && self.bindings.is_empty()
            && self.shots.is_empty()
    }
}

impl Clip {
    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string(self).map_err(|e| e.to_string())
    }

    /// Read clipboard text. `None` for text that is no clip; an error for a
    /// clip this version cannot read.
    pub fn from_json(text: &str) -> Option<Result<Self, String>> {
        let value: serde_json::Value = serde_json::from_str(text).ok()?;
        if value.get("kind")?.as_str()? != CLIP_KIND {
            return None;
        }
        let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
        if version > u64::from(CLIP_VERSION) {
            return Some(Err(format!(
                "the clipboard holds a clip of a newer version ({version})"
            )));
        }
        Some(serde_json::from_value(value).map_err(|e| e.to_string()))
    }

    /// The last tick of its keys and cuts, from the first.
    pub fn span(&self) -> Tick {
        let keys = self.keys.iter().flat_map(|t| times(&t.data)).max();
        let shots = self.shots.iter().map(|s| s.at + s.length).max();
        keys.into_iter().chain(shots).max().unwrap_or(0)
    }
}

fn times(data: &TrackData) -> Vec<Tick> {
    match data {
        TrackData::Property { keys, .. } => keys.iter().map(|k| k.t).collect(),
        TrackData::Events(events) => events.iter().map(|e| e.t).collect(),
        TrackData::Clips { clips, .. } => clips.iter().map(|c| c.start).collect(),
        TrackData::Subtitles(lines) => lines.iter().map(|l| l.start).collect(),
    }
}

/// `data` with only the keys `keep` accepts.
fn filtered(data: &TrackData, keep: impl Fn(Id) -> bool) -> TrackData {
    match data {
        TrackData::Property {
            component,
            property,
            keys,
        } => TrackData::Property {
            component: component.clone(),
            property: property.clone(),
            keys: keys.iter().filter(|k| keep(k.id)).cloned().collect(),
        },
        TrackData::Events(events) => {
            TrackData::Events(events.iter().filter(|e| keep(e.id)).cloned().collect())
        }
        TrackData::Clips { driver, clips } => TrackData::Clips {
            driver: driver.clone(),
            clips: clips.iter().filter(|c| keep(c.id)).cloned().collect(),
        },
        TrackData::Subtitles(lines) => {
            TrackData::Subtitles(lines.iter().filter(|l| keep(l.id)).cloned().collect())
        }
    }
}

fn shift(data: &mut TrackData, by: Tick) {
    match data {
        TrackData::Property { keys, .. } => keys.iter_mut().for_each(|k| k.t += by),
        TrackData::Events(events) => events.iter_mut().for_each(|e| e.t += by),
        TrackData::Clips { clips, .. } => clips.iter_mut().for_each(|c| c.start += by),
        TrackData::Subtitles(lines) => lines.iter_mut().for_each(|l| l.start += by),
    }
}

/// What a clip calls the world, which has no binding of its own.
fn world_object() -> ClipObject {
    ClipObject {
        name: crate::WORLD.into(),
        target: Target::Role {
            default: Some(crate::WORLD.into()),
        },
    }
}

/// Whether two tracks drive the same thing.
fn same_target(a: &TrackData, b: &TrackData) -> bool {
    match (a, b) {
        (
            TrackData::Property {
                component: c,
                property: p,
                ..
            },
            TrackData::Property {
                component: d,
                property: q,
                ..
            },
        ) => c == d && p == q,
        (TrackData::Events(a), TrackData::Events(b)) => match (a.first(), b.first()) {
            (Some(a), Some(b)) => a.component == b.component && a.method == b.method,
            _ => true,
        },
        (TrackData::Clips { driver: a, .. }, TrackData::Clips { driver: b, .. }) => a == b,
        (TrackData::Subtitles(_), TrackData::Subtitles(_)) => true,
        _ => false,
    }
}

/// Whether the keys of `from` can live on a track holding `onto`.
fn takes(onto: &TrackData, from: &TrackData) -> bool {
    match (onto, from) {
        (TrackData::Events(_), TrackData::Events(_)) => true,
        (TrackData::Clips { driver: a, .. }, TrackData::Clips { driver: b, .. }) => a == b,
        (TrackData::Subtitles(_), TrackData::Subtitles(_)) => true,
        (TrackData::Property { keys: a, .. }, TrackData::Property { keys: b, .. }) => {
            match (a.first(), b.first()) {
                (Some(a), Some(b)) => {
                    std::mem::discriminant(&a.value) == std::mem::discriminant(&b.value)
                        && a.value.channels().len() == b.value.channels().len()
                }
                _ => true,
            }
        }
        _ => false,
    }
}

impl Sequence {
    fn clip_object(&self, binding: Id) -> Option<ClipObject> {
        if binding == crate::WORLD_BINDING {
            return Some(world_object());
        }
        self.binding(binding).map(|b| ClipObject {
            name: b.name.clone(),
            target: b.target.clone(),
        })
    }

    /// A clip of `picked`, or `None` when it names nothing to copy.
    pub fn copy(&self, picked: Picked<'_>) -> Option<Clip> {
        let mut clip = Clip {
            kind: CLIP_KIND.into(),
            version: CLIP_VERSION,
            ..Clip::default()
        };
        for binding in &self.bindings {
            if picked.bindings.contains(&binding.id) {
                clip.objects.extend(self.clip_object(binding.id));
            }
        }
        for track in &self.tracks {
            let Some(object) = self.clip_object(track.binding) else {
                continue;
            };
            let whole =
                picked.tracks.contains(&track.id) || picked.bindings.contains(&track.binding);
            // Clips and lines are picked as sections.
            let data = if whole {
                track.data.clone()
            } else {
                filtered(&track.data, |key| {
                    picked.keys.contains(&key) || picked.shots.contains(&key)
                })
            };
            if !whole && times(&data).is_empty() {
                continue;
            }
            let clipped = ClipTrack {
                object,
                muted: track.muted,
                locked: whole && track.locked,
                data,
            };
            if whole {
                clip.tracks.push(clipped);
            } else {
                clip.keys.push(clipped);
            }
        }
        for (index, shot) in self.shots.iter().enumerate() {
            if let (true, Some(camera)) = (
                picked.shots.contains(&shot.id),
                self.clip_object(shot.camera),
            ) {
                clip.shots.push(ClipShot {
                    at: shot.start,
                    length: self.shot_end(index) - shot.start,
                    camera,
                    dissolve: shot.dissolve,
                });
            }
        }
        // Times from the first key or cut.
        let origin = clip
            .keys
            .iter()
            .flat_map(|t| times(&t.data))
            .chain(clip.shots.iter().map(|s| s.at))
            .min()
            .unwrap_or(0);
        clip.keys
            .iter_mut()
            .for_each(|t| shift(&mut t.data, -origin));
        clip.shots.iter_mut().for_each(|s| s.at -= origin);
        let empty = clip.objects.is_empty()
            && clip.tracks.is_empty()
            && clip.keys.is_empty()
            && clip.shots.is_empty();
        (!empty).then_some(clip)
    }

    /// The first tick the keys and cuts in `picked` cover, and the one past
    /// their end, where a duplicate of them goes.
    pub fn picked_span(&self, picked: Picked<'_>) -> Option<(Tick, Tick)> {
        let frame = self.ticks_per_frame();
        let keys = self
            .tracks
            .iter()
            .flat_map(|t| times(&filtered(&t.data, |key| picked.keys.contains(&key))))
            .map(|t| (t, t + frame));
        let spans = picked
            .shots
            .iter()
            .filter_map(|id| self.span(*id))
            .map(|(start, length)| (start, start + length));
        let shots = self
            .shots
            .iter()
            .enumerate()
            .filter(|(_, s)| picked.shots.contains(&s.id))
            .map(|(i, s)| (s.start, self.shot_end(i)));
        keys.chain(spans)
            .chain(shots)
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
    }

    /// The binding a clipped object pastes into, made if the sequence has none
    /// for it.
    fn bind_clip(&mut self, object: &ClipObject, made: &mut Pasted) -> Id {
        if *object == world_object() {
            return crate::WORLD_BINDING;
        }
        let same_target = |target: &Target| match (target, &object.target) {
            (Target::Object(a), Target::Object(b)) => a == b,
            _ => false,
        };
        let found = self
            .bindings
            .iter()
            .find(|b| b.name == object.name && b.target == object.target)
            .or_else(|| self.bindings.iter().find(|b| same_target(&b.target)))
            .map(|b| b.id);
        found.unwrap_or_else(|| {
            let id = self.add_binding(object.name.clone(), object.target.clone());
            made.bindings.insert(id);
            id
        })
    }

    /// Put the keys of `data`, `at` ticks on, onto track `track` with fresh
    /// ids. A property key replaces the one at its time.
    fn paste_keys(&mut self, track: Id, data: &TrackData, at: Tick, made: &mut Pasted) {
        let mut next = self.next_id;
        let Some(found) = self.tracks.iter_mut().find(|t| t.id == track && !t.locked) else {
            return;
        };
        match (&mut found.data, data) {
            (TrackData::Property { keys, .. }, TrackData::Property { keys: from, .. }) => {
                for key in from {
                    next += 1;
                    let mut key = key.clone();
                    key.id = next;
                    key.t = (key.t + at).max(0);
                    made.keys.insert(next);
                    match keys.binary_search_by_key(&key.t, |k| k.t) {
                        Ok(i) => keys[i] = key,
                        Err(i) => keys.insert(i, key),
                    }
                }
            }
            (TrackData::Events(events), TrackData::Events(from)) => {
                for event in from {
                    next += 1;
                    let mut event = event.clone();
                    event.id = next;
                    event.t = (event.t + at).max(0);
                    made.keys.insert(next);
                    let i = events.partition_point(|e| e.t <= event.t);
                    events.insert(i, event);
                }
            }
            (TrackData::Clips { clips, .. }, TrackData::Clips { clips: from, .. }) => {
                for clip in from {
                    next += 1;
                    let mut clip = clip.clone();
                    clip.id = next;
                    clip.start = (clip.start + at).max(0);
                    made.shots.insert(next);
                    let i = clips.partition_point(|c| c.start <= clip.start);
                    clips.insert(i, clip);
                }
            }
            (TrackData::Subtitles(lines), TrackData::Subtitles(from)) => {
                for line in from {
                    next += 1;
                    let mut line = line.clone();
                    line.id = next;
                    line.start = (line.start + at).max(0);
                    made.shots.insert(next);
                    let i = lines.partition_point(|c| c.start <= line.start);
                    lines.insert(i, line);
                }
            }
            _ => {}
        }
        self.next_id = next;
    }

    /// Paste `clip`: keys and cuts start at `at`. With one object selected, a
    /// clip from one object goes onto it; with one track selected, keys from
    /// one track go onto it, if it holds the same kind of value.
    pub fn paste(&mut self, clip: &Clip, at: Tick, onto: Onto<'_>) -> Pasted {
        let mut made = Pasted::default();
        let sources: Vec<&ClipObject> = clip
            .objects
            .iter()
            .chain(clip.tracks.iter().chain(&clip.keys).map(|t| &t.object))
            .collect();
        let one_source = sources.windows(2).all(|pair| pair[0] == pair[1]);
        let retarget = one_source
            .then(|| one(onto.bindings))
            .flatten()
            .filter(|id| self.binding(*id).is_some());

        if retarget.is_none() {
            for object in &clip.objects {
                self.bind_clip(object, &mut made);
            }
        }
        for track in &clip.tracks {
            let binding = retarget
                .filter(|_| track.object != world_object())
                .unwrap_or_else(|| self.bind_clip(&track.object, &mut made));
            // A second track of one property would fight the first, so it
            // arrives muted.
            let taken = matches!(track.data, TrackData::Property { .. })
                && self
                    .tracks
                    .iter()
                    .any(|t| t.binding == binding && same_target(&t.data, &track.data));
            let id = self.add_track(binding, filtered(&track.data, |_| false));
            let mut unused = Pasted::default();
            self.paste_keys(id, &track.data, 0, &mut unused);
            if let Some(added) = self.tracks.iter_mut().find(|t| t.id == id) {
                added.muted = track.muted || taken;
                added.locked = track.locked;
            }
            made.tracks.insert(id);
        }
        let only_track = (clip.keys.len() == 1)
            .then(|| one(onto.tracks))
            .flatten()
            .and_then(|id| self.track(id))
            .filter(|t| takes(&t.data, &clip.keys[0].data))
            .map(|t| t.id);
        for group in &clip.keys {
            let track = only_track.unwrap_or_else(|| {
                let binding = retarget
                    .filter(|_| group.object != world_object())
                    .unwrap_or_else(|| self.bind_clip(&group.object, &mut made));
                let found = self
                    .tracks
                    .iter()
                    .find(|t| {
                        t.binding == binding
                            && same_target(&t.data, &group.data)
                            && takes(&t.data, &group.data)
                    })
                    .map(|t: &Track| t.id);
                found.unwrap_or_else(|| self.add_track(binding, filtered(&group.data, |_| false)))
            });
            self.paste_keys(track, &group.data, at, &mut made);
        }
        for shot in &clip.shots {
            let camera = self.bind_clip(&shot.camera, &mut made);
            let from = at + shot.at;
            if let Some(id) = self.overwrite_shots(from, from + shot.length, camera) {
                self.set_dissolve(id, shot.dissolve);
                made.shots.insert(id);
            }
        }
        made
    }

    /// Copies of the keys in `ids`, `delta` on, leaving the originals: what an
    /// Alt-drag makes. Returns their ids; none when `delta` is zero.
    pub fn duplicate_keys(&mut self, ids: &BTreeSet<Id>, delta: Tick) -> BTreeSet<Id> {
        let mut made = Pasted::default();
        if delta == 0 {
            return made.keys;
        }
        let duration = self.duration;
        let copies: Vec<(Id, TrackData)> = self
            .tracks
            .iter()
            .filter(|t| !t.locked)
            .map(|t| (t.id, filtered(&t.data, |key| ids.contains(&key))))
            .filter(|(_, data)| !times(data).is_empty())
            .collect();
        for (track, mut data) in copies {
            match &mut data {
                TrackData::Property { keys, .. } => keys
                    .iter_mut()
                    .for_each(|k| k.t = (k.t + delta).clamp(0, duration)),
                TrackData::Events(events) => events
                    .iter_mut()
                    .for_each(|e| e.t = (e.t + delta).clamp(0, duration)),
                TrackData::Clips { clips, .. } => clips
                    .iter_mut()
                    .for_each(|c| c.start = (c.start + delta).clamp(0, duration)),
                TrackData::Subtitles(lines) => lines
                    .iter_mut()
                    .for_each(|l| l.start = (l.start + delta).clamp(0, duration)),
            }
            self.paste_keys(track, &data, 0, &mut made);
        }
        made.keys
    }
}

/// The only id of `set`.
fn one(set: &BTreeSet<Id>) -> Option<Id> {
    (set.len() == 1).then(|| set.first().copied()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Value, TICKS_PER_SECOND};

    const S: Tick = TICKS_PER_SECOND;

    fn position() -> TrackData {
        TrackData::Property {
            component: "Transform".into(),
            property: "position".into(),
            keys: Vec::new(),
        }
    }

    fn sequence() -> (Sequence, Id, Id, BTreeSet<Id>) {
        let mut seq = Sequence::new("t");
        let a = seq.add_binding("A", Target::Object("a".into()));
        let track = seq.add_track(a, position());
        let keys = [1, 3]
            .map(|t| seq.set_key(track, t * S, Value::Number(t as f64)).unwrap())
            .into();
        (seq, a, track, keys)
    }

    fn keys_of(seq: &Sequence, track: Id) -> Vec<(Id, Tick)> {
        match &seq.track(track).unwrap().data {
            TrackData::Property { keys, .. } => keys.iter().map(|k| (k.id, k.t)).collect(),
            TrackData::Events(e) => e.iter().map(|e| (e.id, e.t)).collect(),
            _ => Vec::new(),
        }
    }

    fn none() -> BTreeSet<Id> {
        BTreeSet::new()
    }

    fn copy(seq: &Sequence, keys: &BTreeSet<Id>, tracks: &BTreeSet<Id>) -> Clip {
        let empty = none();
        let clip = seq
            .copy(Picked {
                keys,
                tracks,
                bindings: &empty,
                shots: &empty,
            })
            .unwrap();
        // Through the clipboard's text.
        Clip::from_json(&clip.to_json().unwrap()).unwrap().unwrap()
    }

    #[test]
    fn keys_paste_at_the_playhead_with_their_spacing_and_fresh_ids() {
        let (mut seq, _, track, keys) = sequence();
        let clip = copy(&seq, &keys, &none());
        let made = seq.paste(&clip, 5 * S, Onto::default());
        let all = keys_of(&seq, track);
        assert_eq!(
            all.iter().map(|k| k.1).collect::<Vec<_>>(),
            [S, 3 * S, 5 * S, 7 * S]
        );
        assert_eq!(made.keys.len(), 2);
        assert!(made.keys.iter().all(|id| !keys.contains(id)));
        assert!(made.tracks.is_empty() && made.bindings.is_empty());
    }

    #[test]
    fn keys_paste_into_another_sequence_making_the_object_and_track() {
        let (seq, _, _, keys) = sequence();
        let clip = copy(&seq, &keys, &none());
        let mut other = Sequence::new("o");
        let made = other.paste(&clip, 0, Onto::default());
        assert_eq!(other.bindings.len(), 1);
        assert_eq!(other.bindings[0].target, Target::Object("a".into()));
        let track = other.tracks[0].id;
        assert_eq!(keys_of(&other, track).len(), 2);
        assert_eq!(made.bindings.len(), 1);
    }

    #[test]
    fn a_selected_object_or_track_takes_the_paste() {
        let (mut seq, _, track, keys) = sequence();
        let b = seq.add_binding("B", Target::Object("b".into()));
        let clip = copy(&seq, &none(), &[track].into());
        let selected = [b].into();
        let made = seq.paste(
            &clip,
            0,
            Onto {
                tracks: &none(),
                bindings: &selected,
            },
        );
        let pasted = seq.track(*made.tracks.first().unwrap()).unwrap();
        assert_eq!((pasted.binding, pasted.muted), (b, false));

        let other = seq.add_track(b, position());
        let clip = copy(&seq, &keys, &none());
        let selected = [other].into();
        seq.paste(
            &clip,
            0,
            Onto {
                tracks: &selected,
                bindings: &none(),
            },
        );
        assert_eq!(keys_of(&seq, other).len(), 2);
        assert_eq!(keys_of(&seq, track).len(), 2);
    }

    #[test]
    fn a_duplicated_property_track_arrives_muted() {
        let (mut seq, a, track, _) = sequence();
        let clip = copy(&seq, &none(), &[track].into());
        let made = seq.paste(&clip, 0, Onto::default());
        let copy = seq.track(*made.tracks.first().unwrap()).unwrap();
        assert!(copy.muted);
        assert_eq!(copy.binding, a);
        assert_eq!(keys_of(&seq, copy.id).len(), 2);
    }

    #[test]
    fn cuts_paste_over_what_is_there_and_the_rest_resumes() {
        let mut seq = Sequence::new("t");
        let a = seq.add_binding("A", Target::Object("a".into()));
        let b = seq.add_binding("B", Target::Object("b".into()));
        seq.punch_camera(0, a);
        seq.punch_camera(2 * S, b);
        seq.punch_camera(3 * S, a);
        let shot: BTreeSet<Id> = [seq.shots[1].id].into();
        let empty = none();
        let clip = seq
            .copy(Picked {
                keys: &empty,
                tracks: &empty,
                bindings: &empty,
                shots: &shot,
            })
            .unwrap();
        let made = seq.paste(&clip, 6 * S, Onto::default());
        let cuts: Vec<_> = seq.shots.iter().map(|s| (s.start, s.camera)).collect();
        assert_eq!(
            cuts,
            [(0, a), (2 * S, b), (3 * S, a), (6 * S, b), (7 * S, a)]
        );
        assert_eq!(made.shots, [seq.shots[3].id].into());
    }

    #[test]
    fn duplicated_keys_leave_the_originals() {
        let (mut seq, _, track, keys) = sequence();
        assert!(seq.duplicate_keys(&keys, 0).is_empty());
        let made = seq.duplicate_keys(&keys, S / 2);
        assert_eq!(made.len(), 2);
        assert_eq!(keys_of(&seq, track).len(), 4);
    }

    #[test]
    fn other_text_is_no_clip_and_a_newer_clip_is_refused() {
        assert!(Clip::from_json("hello").is_none());
        assert!(Clip::from_json("{\"a\":1}").is_none());
        let newer = format!("{{\"kind\":\"{CLIP_KIND}\",\"version\":99}}");
        assert!(Clip::from_json(&newer).unwrap().is_err());
    }
}
