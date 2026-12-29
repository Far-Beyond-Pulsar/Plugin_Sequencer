//! Sub-sequences, flattened into the sequence that holds them, so playback
//! and preview deal with one sequence.

use std::collections::BTreeMap;

use crate::{Id, Sequence, Shot, SubSequence, TrackData};

/// How deep sub-sequences may nest, which also ends a cycle.
pub const MAX_DEPTH: usize = 8;

impl Sequence {
    /// This sequence with every sub-sequence's tracks, cuts and markers
    /// copied in at its offset. `load` reads a sub-sequence by path; those it
    /// cannot read, and those nested too deep, are reported and left out.
    pub fn flatten(
        &self,
        load: &mut dyn FnMut(&str) -> Result<Sequence, String>,
    ) -> (Sequence, Vec<String>) {
        let mut out = self.clone();
        let mut problems = Vec::new();
        out.subsequences.clear();
        for sub in &self.subsequences {
            out.include(sub, load, 1, &mut problems);
        }
        (out, problems)
    }

    fn include(
        &mut self,
        sub: &SubSequence,
        load: &mut dyn FnMut(&str) -> Result<Sequence, String>,
        depth: usize,
        problems: &mut Vec<String>,
    ) {
        if depth > MAX_DEPTH {
            problems.push(format!("{}: nested too deep (a cycle?)", sub.path));
            return;
        }
        let mut child = match load(&sub.path) {
            Ok(child) => child,
            Err(error) => {
                problems.push(format!("{}: {error}", sub.path));
                return;
            }
        };
        let nested = std::mem::take(&mut child.subsequences);
        for inner in &nested {
            child.include(inner, load, depth + 1, problems);
        }
        let (from, to) = (sub.start, (sub.start + child.duration).min(self.duration));
        if from >= to {
            return;
        }
        // Bindings with one name and target are one binding.
        let mut ids: BTreeMap<Id, Id> = BTreeMap::new();
        for binding in &child.bindings {
            let same = self
                .bindings
                .iter()
                .find(|b| b.name == binding.name && b.target == binding.target)
                .map(|b| b.id);
            let id = same
                .unwrap_or_else(|| self.add_binding(binding.name.clone(), binding.target.clone()));
            ids.insert(binding.id, id);
        }
        for track in &child.tracks {
            let Some(&binding) = ids.get(&track.binding) else {
                continue;
            };
            let mut track = track.clone();
            track.id = self.alloc_id();
            track.binding = binding;
            // Folders are the child's own.
            track.folder = None;
            let (lo, hi) = track.window.unwrap_or((0, child.duration));
            track.window = Some(((lo + from).min(to), (hi + from).min(to)));
            match &mut track.data {
                TrackData::Property { keys, .. } => {
                    for key in keys {
                        key.id = self.alloc_id();
                        key.t += from;
                    }
                }
                TrackData::Events(events) => {
                    events.retain(|e| e.t + from <= to);
                    for event in events {
                        event.id = self.alloc_id();
                        event.t += from;
                    }
                }
            }
            self.tracks.push(track);
        }
        self.include_shots(&child.shots, &ids, from, to);
        for marker in &child.markers {
            if marker.t + from <= to {
                self.add_marker(marker.t + from, marker.name.clone());
            }
        }
    }

    /// The child's cuts over `[from, to)`; this sequence's camera resumes
    /// after.
    fn include_shots(
        &mut self,
        shots: &[Shot],
        ids: &BTreeMap<Id, Id>,
        from: crate::Tick,
        to: crate::Tick,
    ) {
        if shots.is_empty() {
            return;
        }
        let resume = self.shot_at(to).map(|s| s.camera);
        self.shots.retain(|s| s.start < from || s.start >= to);
        let mut added: Vec<Shot> = Vec::new();
        for shot in shots.iter().filter(|s| s.start + from < to) {
            let Some(&camera) = ids.get(&shot.camera) else {
                continue;
            };
            added.push(Shot {
                id: self.alloc_id(),
                start: shot.start + from,
                camera,
            });
        }
        if let Some(camera) = resume {
            if to < self.duration && !self.shots.iter().any(|s| s.start == to) {
                added.push(Shot {
                    id: self.alloc_id(),
                    start: to,
                    camera,
                });
            }
        }
        self.shots.extend(added);
        self.shots.sort_by_key(|s| s.start);
    }
}
