//! What is selected in the open sequence, by id, one set a kind.

use std::collections::BTreeSet;

use sequencer_format::{Id, Pasted, Picked, Sequence, TrackData};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Property keys and events.
    Key,
    Track,
    Binding,
    /// Spans on the timeline: camera cuts and sub-sequences.
    Section,
    Folder,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub keys: BTreeSet<Id>,
    pub tracks: BTreeSet<Id>,
    pub bindings: BTreeSet<Id>,
    pub sections: BTreeSet<Id>,
    pub folders: BTreeSet<Id>,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
            && self.tracks.is_empty()
            && self.bindings.is_empty()
            && self.sections.is_empty()
            && self.folders.is_empty()
    }

    /// What the clipboard takes.
    pub fn picked(&self) -> Picked<'_> {
        Picked {
            keys: &self.keys,
            tracks: &self.tracks,
            bindings: &self.bindings,
            shots: &self.sections,
        }
    }

    /// What a paste made: its keys, cuts and tracks, or its objects when it
    /// made nothing else.
    pub fn of_pasted(made: Pasted) -> Self {
        let others = !(made.keys.is_empty() && made.tracks.is_empty() && made.shots.is_empty());
        Self {
            keys: made.keys,
            tracks: made.tracks,
            sections: made.shots,
            bindings: if others {
                BTreeSet::new()
            } else {
                made.bindings
            },
            folders: BTreeSet::new(),
        }
    }

    fn of(&mut self, kind: Kind) -> &mut BTreeSet<Id> {
        match kind {
            Kind::Key => &mut self.keys,
            Kind::Track => &mut self.tracks,
            Kind::Binding => &mut self.bindings,
            Kind::Section => &mut self.sections,
            Kind::Folder => &mut self.folders,
        }
    }

    /// A click on `ids`. Extending toggles them; otherwise they become the
    /// selection, unless they are all in it already (so that a drag moves
    /// everything selected).
    pub fn pick(&mut self, kind: Kind, ids: &[Id], extend: bool) {
        let set = self.of(kind);
        let held = ids.iter().all(|id| set.contains(id));
        if extend {
            for id in ids {
                if held {
                    set.remove(id);
                } else {
                    set.insert(*id);
                }
            }
        } else if !held {
            *self = Self::default();
            self.of(kind).extend(ids);
        }
    }

    /// A click that starts no drag: `ids` alone, or toggled when extending.
    pub fn click(&mut self, kind: Kind, ids: &[Id], extend: bool) {
        if !extend {
            *self = Self::default();
        }
        self.pick(kind, ids, extend);
    }

    /// Every key and event of the tracks that can be edited.
    pub fn all_keys(sequence: &Sequence) -> Self {
        Self {
            keys: sequence
                .tracks
                .iter()
                .filter(|t| !t.locked)
                .flat_map(|t| key_ids(&t.data))
                .collect(),
            ..Self::default()
        }
    }

    /// Drop what `sequence` no longer has.
    pub fn retain_existing(&mut self, sequence: &Sequence) {
        if !self.keys.is_empty() {
            let keys: BTreeSet<Id> = sequence
                .tracks
                .iter()
                .flat_map(|t| key_ids(&t.data))
                .collect();
            self.keys.retain(|id| keys.contains(id));
        }
        self.tracks.retain(|id| sequence.track(*id).is_some());
        self.bindings.retain(|id| sequence.binding(*id).is_some());
        self.sections.retain(|id| {
            sequence.shots.iter().any(|s| s.id == *id)
                || sequence.subsequence(*id).is_some()
                || sequence.is_span(*id)
                || sequence.marker(*id).is_some()
        });
        self.folders.retain(|id| sequence.folder(*id).is_some());
    }

    /// The tracks selected themselves or through a key of theirs.
    pub fn tracks_touched(&self, sequence: &Sequence) -> Vec<Id> {
        sequence
            .tracks
            .iter()
            .filter(|t| {
                self.tracks.contains(&t.id) || key_ids(&t.data).any(|key| self.keys.contains(&key))
            })
            .map(|t| t.id)
            .collect()
    }
}

/// The ids of a track's keys or events.
pub fn key_ids(data: &TrackData) -> impl Iterator<Item = Id> + '_ {
    let (keys, events) = match data {
        TrackData::Property { keys, .. } => (keys.as_slice(), [].as_slice()),
        TrackData::Events(events) => ([].as_slice(), events.as_slice()),
        // Clips and subtitles are picked as sections.
        TrackData::Clips { .. } | TrackData::Subtitles(_) => ([].as_slice(), [].as_slice()),
    };
    keys.iter().map(|k| k.id).chain(events.iter().map(|e| e.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &[Id]) -> BTreeSet<Id> {
        ids.iter().copied().collect()
    }

    #[test]
    fn a_click_replaces_and_extending_toggles() {
        let mut selection = Selection::default();
        selection.pick(Kind::Key, &[1, 2], false);
        // Grabbing a key already selected keeps the rest, to drag them all.
        selection.pick(Kind::Key, &[1], false);
        assert_eq!(selection.keys, set(&[1, 2]));
        selection.pick(Kind::Track, &[7], true);
        selection.pick(Kind::Key, &[2], true);
        assert_eq!(
            (&selection.keys, &selection.tracks),
            (&set(&[1]), &set(&[7]))
        );
        // Another kind without extending replaces everything.
        selection.pick(Kind::Section, &[9], false);
        assert_eq!(
            selection,
            Selection {
                sections: set(&[9]),
                ..Selection::default()
            }
        );
        selection.click(Kind::Binding, &[3], false);
        selection.click(Kind::Binding, &[3], false);
        assert_eq!(selection.bindings, set(&[3]));
        assert!(selection.sections.is_empty());
    }
}
