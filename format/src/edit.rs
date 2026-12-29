//! The edits the timeline makes. Each keeps the ordering invariants; undo is
//! a clone of the sequence taken before the edit.

use std::collections::BTreeSet;

use crate::{Id, Interp, Key, Marker, Sequence, Shot, Target, Tick, Track, TrackData, Value};

impl Sequence {
    pub fn add_binding(&mut self, name: impl Into<String>, target: Target) -> Id {
        let id = self.alloc_id();
        self.bindings.push(crate::Binding {
            id,
            name: name.into(),
            target,
            folder: None,
        });
        id
    }

    /// A new role, named `name` or the next free `name 2`, `name 3`, ...
    pub fn add_role(&mut self, name: &str) -> Id {
        let name = self.free_binding_name(name, None);
        self.add_binding(name, Target::Role { default: None })
    }

    /// `name`, or `name` with the first number no other binding than `except`
    /// has. Play calls and player components fill roles by name.
    pub(crate) fn free_binding_name(&self, name: &str, except: Option<Id>) -> String {
        let taken = |name: &str| {
            self.bindings
                .iter()
                .any(|b| Some(b.id) != except && b.name == name)
        };
        let mut candidate = name.to_owned();
        let mut number = 2;
        while taken(&candidate) {
            candidate = format!("{name} {number}");
            number += 1;
        }
        candidate
    }

    /// Rename a binding; an empty name is ignored.
    pub fn rename_binding(&mut self, id: Id, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let name = self.free_binding_name(name, Some(id));
        if let Some(binding) = self.bindings.iter_mut().find(|b| b.id == id) {
            binding.name = name;
        }
    }

    pub fn set_target(&mut self, id: Id, target: Target) {
        if let Some(binding) = self.bindings.iter_mut().find(|b| b.id == id) {
            binding.target = target;
        }
    }

    pub fn add_track(&mut self, binding: Id, data: TrackData) -> Id {
        let id = self.alloc_id();
        self.tracks.push(Track {
            id,
            binding,
            muted: false,
            locked: false,
            window: None,
            folder: None,
            data,
        });
        id
    }

    pub fn remove_track(&mut self, id: Id) {
        self.tracks.retain(|t| t.id != id);
    }

    /// Remove the tracks in `ids`; locked ones stay.
    pub fn remove_tracks(&mut self, ids: &BTreeSet<Id>) {
        self.tracks.retain(|t| t.locked || !ids.contains(&t.id));
    }

    /// Remove the bindings in `ids` with their tracks and their camera cuts.
    /// A binding with a locked track stays.
    pub fn remove_bindings(&mut self, ids: &BTreeSet<Id>) {
        let tracks = &self.tracks;
        let removed: BTreeSet<Id> = ids
            .iter()
            .copied()
            // The world is no object: its tracks stay.
            .filter(|id| *id != crate::WORLD_BINDING)
            .filter(|id| !tracks.iter().any(|t| t.binding == *id && t.locked))
            .collect();
        self.bindings.retain(|b| !removed.contains(&b.id));
        self.tracks.retain(|t| !removed.contains(&t.binding));
        self.folders
            .retain(|f| f.binding.is_none_or(|b| !removed.contains(&b)));
        self.retain_shots(|s| !removed.contains(&s.camera));
    }

    /// Set the key of property track `track` at `t`, adding it if there is
    /// none. `None` for a missing, locked or non-property track.
    pub fn set_key(&mut self, track: Id, t: Tick, value: Value) -> Option<Id> {
        let new_id = self.next_id + 1;
        let track = self.tracks.iter_mut().find(|tr| tr.id == track)?;
        if track.locked {
            return None;
        }
        let TrackData::Property { keys, .. } = &mut track.data else {
            return None;
        };
        let interp = if value.channels().is_empty() {
            Interp::Step
        } else {
            Interp::Auto
        };
        match keys.binary_search_by_key(&t, |k| k.t) {
            Ok(i) => {
                keys[i].value = value;
                Some(keys[i].id)
            }
            Err(i) => {
                keys.insert(
                    i,
                    Key {
                        id: new_id,
                        t,
                        value,
                        interp,
                        tangents: None,
                    },
                );
                self.alloc_id();
                Some(new_id)
            }
        }
    }

    /// Move the keys and events in `ids` by `delta`, clamped to the sequence.
    /// A moved key replaces one it lands on.
    pub fn move_keys(&mut self, ids: &BTreeSet<Id>, delta: Tick) {
        let duration = self.duration;
        for track in self.tracks.iter_mut().filter(|t| !t.locked) {
            match &mut track.data {
                TrackData::Property { keys, .. } => {
                    let mut moved = Vec::new();
                    keys.retain(|k| {
                        let selected = ids.contains(&k.id);
                        if selected {
                            moved.push(k.clone());
                        }
                        !selected
                    });
                    for mut key in moved {
                        key.t = (key.t + delta).clamp(0, duration);
                        match keys.binary_search_by_key(&key.t, |k| k.t) {
                            Ok(i) => keys[i] = key,
                            Err(i) => keys.insert(i, key),
                        }
                    }
                }
                TrackData::Events(events) => {
                    for event in events.iter_mut().filter(|e| ids.contains(&e.id)) {
                        event.t = (event.t + delta).clamp(0, duration);
                    }
                    events.sort_by_key(|e| e.t);
                }
                // Clips and lines are moved as spans (`move_span`).
                TrackData::Clips { .. } | TrackData::Subtitles(_) => {}
            }
        }
    }

    /// Add `delta` to channel `channel` of the property keys in `ids`.
    pub fn offset_keys(&mut self, ids: &BTreeSet<Id>, channel: usize, delta: f64) {
        for track in self.tracks.iter_mut().filter(|t| !t.locked) {
            if let TrackData::Property { keys, .. } = &mut track.data {
                for key in keys.iter_mut().filter(|k| ids.contains(&k.id)) {
                    key.value = key.value.offset(channel, delta);
                }
            }
        }
    }

    pub fn delete_keys(&mut self, ids: &BTreeSet<Id>) {
        for track in self.tracks.iter_mut().filter(|t| !t.locked) {
            match &mut track.data {
                TrackData::Property { keys, .. } => keys.retain(|k| !ids.contains(&k.id)),
                TrackData::Events(events) => events.retain(|e| !ids.contains(&e.id)),
                TrackData::Clips { .. } | TrackData::Subtitles(_) => {}
            }
        }
    }

    // ── Camera cuts ─────────────────────────────────────────────────────

    /// Cut to `camera` from `t` until the next cut (live switching). The first
    /// cut of a sequence covers it from the start.
    pub fn punch_camera(&mut self, t: Tick, camera: Id) {
        let t = self.snap(t).clamp(0, self.duration - 1);
        let index = self.shots.partition_point(|s| s.start <= t);
        let Some(current) = index.checked_sub(1).map(|i| &mut self.shots[i]) else {
            let id = self.alloc_id();
            self.shots.push(Shot {
                id,
                start: 0,
                camera,
                dissolve: 0,
            });
            return;
        };
        if current.camera == camera {
            return;
        }
        if current.start == t {
            current.camera = camera;
            self.join_shot(index);
            self.join_shot(index - 1);
        } else {
            let id = self.alloc_id();
            self.shots.insert(
                index,
                Shot {
                    id,
                    start: t,
                    camera,
                    dissolve: 0,
                },
            );
            self.join_shot(index + 1);
        }
    }

    /// Split the shot under `t`, so its second half can change camera.
    pub fn split_shot(&mut self, t: Tick) {
        let index = self.shots.partition_point(|s| s.start <= t);
        if index == 0 || t >= self.duration || self.shots[index - 1].start == t {
            return;
        }
        let camera = self.shots[index - 1].camera;
        let id = self.alloc_id();
        self.shots.insert(
            index,
            Shot {
                id,
                start: t,
                camera,
                dissolve: 0,
            },
        );
    }

    /// Move the cut that starts shot `index`, keeping both neighbours at least
    /// a frame long.
    pub fn roll_cut(&mut self, index: usize, t: Tick) {
        if index == 0 || index >= self.shots.len() {
            return;
        }
        let frame = self.ticks_per_frame();
        let low = self.shots[index - 1].start + frame;
        let high = self.shot_end(index) - frame;
        if low <= high {
            self.shots[index].start = t.clamp(low, high);
        }
    }

    /// Show `camera` over `[from, to)`, replacing what was there; the cut that
    /// was on air at `to` resumes. Returns the shot showing `camera` from
    /// `from`, `None` for an empty span.
    pub fn overwrite_shots(&mut self, from: Tick, to: Tick, camera: Id) -> Option<Id> {
        let (from, to) = (from.clamp(0, self.duration), to.clamp(0, self.duration));
        if from >= to {
            return None;
        }
        let resume = self.shot_at(to).map(|s| s.camera);
        self.shots.retain(|s| s.start < from || s.start >= to);
        let index = self.shots.partition_point(|s| s.start < from);
        let start = if index == 0 { 0 } else { from };
        let id = self.alloc_id();
        self.shots.insert(
            index,
            Shot {
                id,
                start,
                camera,
                dissolve: 0,
            },
        );
        if let Some(resume) = resume {
            if to < self.duration && self.shots.iter().all(|s| s.start != to) {
                let id = self.alloc_id();
                self.shots.insert(
                    index + 1,
                    Shot {
                        id,
                        start: to,
                        camera: resume,
                        dissolve: 0,
                    },
                );
            }
        }
        self.join_shot(index + 1);
        let before = index.checked_sub(1).map(|i| self.shots[i].clone());
        self.join_shot(index);
        match before {
            Some(before) if before.camera == camera => Some(before.id),
            _ => Some(id),
        }
    }

    /// Remove the shots in `ids`; their neighbours take over the time.
    pub fn delete_shots(&mut self, ids: &BTreeSet<Id>) {
        self.retain_shots(|s| !ids.contains(&s.id));
    }

    fn retain_shots(&mut self, keep: impl FnMut(&Shot) -> bool) {
        self.shots.retain(keep);
        if let Some(first) = self.shots.first_mut() {
            first.start = 0;
        }
    }

    /// Drop the cut of shot `index` if it shows the camera already on air.
    /// Only the cut just changed is joined: other splits are the user's.
    fn join_shot(&mut self, index: usize) {
        let same = index > 0
            && self
                .shots
                .get(index)
                .is_some_and(|shot| shot.camera == self.shots[index - 1].camera);
        if same {
            self.shots.remove(index);
        }
    }

    pub fn add_marker(&mut self, t: Tick, name: impl Into<String>) -> Id {
        let id = self.alloc_id();
        let index = self.markers.partition_point(|m| m.t <= t);
        self.markers.insert(
            index,
            Marker {
                id,
                t,
                name: name.into(),
                action: None,
            },
        );
        id
    }

    /// Change the length; keys, cuts and markers past the end are kept but the
    /// cuts beyond it are dropped, as they could never show.
    pub fn set_duration(&mut self, duration: Tick) {
        self.duration = duration.max(self.ticks_per_frame());
        let end = self.duration;
        self.shots.retain(|s| s.start < end);
    }
}
