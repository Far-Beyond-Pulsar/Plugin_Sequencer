//! Folders that group the track list. A top-level folder holds objects and
//! folders; a folder of an object holds its tracks and folders. They change
//! nothing about playback.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{Id, Sequence};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub id: Id,
    pub name: String,
    /// `0xRRGGBB`.
    #[serde(default = "default_color")]
    pub color: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Id>,
    /// The object whose tracks it groups; `None` at the top level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<Id>,
}

pub const FOLDER_COLORS: [u32; 8] = [
    0x8a8f98, 0xe4574f, 0xe8954f, 0xe8c84f, 0x5fbf6a, 0x58c4d0, 0x4f9de8, 0xc46be0,
];

fn default_color() -> u32 {
    FOLDER_COLORS[0]
}

impl Sequence {
    pub fn folder(&self, id: Id) -> Option<&Folder> {
        self.folders.iter().find(|f| f.id == id)
    }

    /// `folder` and the folders it is in, innermost first. Ends at a cycle.
    pub fn folder_chain(&self, folder: Option<Id>) -> impl Iterator<Item = &Folder> {
        let mut seen = BTreeSet::new();
        std::iter::successors(folder.and_then(|id| self.folder(id)), move |f| {
            seen.insert(f.id);
            f.parent
                .filter(|p| !seen.contains(p))
                .and_then(|p| self.folder(p))
        })
    }

    /// A new folder inside `parent`, or at the top of `binding`'s list (of the
    /// whole list with `None`).
    pub fn add_folder(
        &mut self,
        name: impl Into<String>,
        parent: Option<Id>,
        binding: Option<Id>,
    ) -> Id {
        let parent = parent.and_then(|id| self.folder(id)).cloned();
        let id = self.alloc_id();
        self.folders.push(Folder {
            id,
            name: name.into(),
            color: default_color(),
            binding: parent.as_ref().map_or(binding, |p| p.binding),
            parent: parent.map(|p| p.id),
        });
        id
    }

    pub fn rename_folder(&mut self, id: Id, name: &str) {
        let name = name.trim();
        if let Some(folder) = self.folders.iter_mut().find(|f| f.id == id) {
            if !name.is_empty() {
                folder.name = name.to_owned();
            }
        }
    }

    pub fn set_folder_color(&mut self, id: Id, color: u32) {
        if let Some(folder) = self.folders.iter_mut().find(|f| f.id == id) {
            folder.color = color;
        }
    }

    /// Remove the folders in `ids`; what they hold moves up to their parent.
    pub fn remove_folders(&mut self, ids: &BTreeSet<Id>) {
        for &id in ids {
            let Some(parent) = self.folder(id).map(|f| f.parent) else {
                continue;
            };
            self.folders.retain(|f| f.id != id);
            for slot in self
                .folders
                .iter_mut()
                .map(|f| &mut f.parent)
                .chain(self.bindings.iter_mut().map(|b| &mut b.folder))
                .chain(self.tracks.iter_mut().map(|t| &mut t.folder))
            {
                if *slot == Some(id) {
                    *slot = parent;
                }
            }
        }
    }

    /// Move the objects, tracks and folders in `ids` into `folder`, or with
    /// `None` out of every folder. An item stays where it is when the folder
    /// cannot hold it: an object goes only into a top-level folder, a track
    /// only into a folder of its object, and a folder never into itself.
    /// Returns whether anything moved.
    pub fn move_to_folder(&mut self, ids: &BTreeSet<Id>, folder: Option<Id>) -> bool {
        let target = match folder {
            Some(id) => match self.folder(id) {
                Some(found) => Some((id, found.binding)),
                None => return false,
            },
            None => None,
        };
        let inside: BTreeSet<Id> = self.folder_chain(folder).map(|f| f.id).collect();
        let holds = |binding: Option<Id>| target.is_none_or(|(_, of)| of == binding);
        let mut moved = false;
        let mut set = |slot: &mut Option<Id>| {
            moved |= *slot != folder;
            *slot = folder;
        };
        for f in &mut self.folders {
            if ids.contains(&f.id) && !inside.contains(&f.id) && holds(f.binding) {
                set(&mut f.parent);
            }
        }
        for binding in &mut self.bindings {
            if ids.contains(&binding.id) && holds(None) {
                set(&mut binding.folder);
            }
        }
        for track in &mut self.tracks {
            if ids.contains(&track.id) && holds(Some(track.binding)) {
                set(&mut track.folder);
            }
        }
        moved
    }

    /// Mute every track that neither is in `solo` itself nor through its
    /// object or a folder around either. Nothing changes with an empty set.
    /// For what is shown; a saved sequence is never soloed.
    pub fn mute_all_but(&mut self, solo: &BTreeSet<Id>) {
        if solo.is_empty() {
            return;
        }
        let silenced = self.silenced_by(solo);
        for track in &mut self.tracks {
            track.muted |= silenced.contains(&track.id);
        }
    }

    /// The tracks `solo` silences.
    pub fn silenced_by(&self, solo: &BTreeSet<Id>) -> BTreeSet<Id> {
        if solo.is_empty() {
            return BTreeSet::new();
        }
        let in_solo = |folder| self.folder_chain(folder).any(|f| solo.contains(&f.id));
        self.tracks
            .iter()
            .filter(|t| {
                let binding = self.binding(t.binding).and_then(|b| b.folder);
                !(solo.contains(&t.id)
                    || solo.contains(&t.binding)
                    || in_solo(t.folder)
                    || in_solo(binding))
            })
            .map(|t| t.id)
            .collect()
    }

    /// Drop folder references a hand-edited file got wrong.
    pub(crate) fn normalize_folders(&mut self) {
        let bindings: BTreeSet<Id> = self.bindings.iter().map(|b| b.id).collect();
        self.folders
            .retain(|f| f.binding.is_none_or(|b| bindings.contains(&b)));
        let of: Vec<(Id, Option<Id>)> = self.folders.iter().map(|f| (f.id, f.binding)).collect();
        let fits = |folder: Id, binding: Option<Id>| of.contains(&(folder, binding));
        for folder in &mut self.folders {
            folder.parent = folder
                .parent
                .filter(|p| *p != folder.id && fits(*p, folder.binding));
        }
        for binding in &mut self.bindings {
            binding.folder = binding.folder.filter(|f| fits(*f, None));
        }
        for track in &mut self.tracks {
            track.folder = track.folder.filter(|f| fits(*f, Some(track.binding)));
        }
        // A cycle of parents would hide its folders: cut it.
        for i in 0..self.folders.len() {
            let id = self.folders[i].id;
            let mut at = self.folders[i].parent;
            for _ in 0..self.folders.len() {
                if at == Some(id) {
                    self.folders[i].parent = None;
                    break;
                }
                at = at.and_then(|p| self.folder(p)).and_then(|f| f.parent);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Target, TrackData};

    fn sequence() -> (Sequence, Id, Id, Id) {
        let mut seq = Sequence::new("t");
        let a = seq.add_binding("A", Target::Object("a".into()));
        let b = seq.add_binding("B", Target::Object("b".into()));
        let track = seq.add_track(a, TrackData::Events(Vec::new()));
        (seq, a, b, track)
    }

    #[test]
    fn folders_hold_what_fits_and_give_it_up_when_removed() {
        let (mut seq, a, b, track) = sequence();
        let top = seq.add_folder("Characters", None, None);
        let inner = seq.add_folder("Extras", Some(top), None);
        let own = seq.add_folder("Audio", None, Some(a));
        assert!(seq.move_to_folder(&[a, b].into(), Some(inner)));
        assert!(!seq.move_to_folder(&[track].into(), Some(top)));
        assert!(seq.move_to_folder(&[track].into(), Some(own)));
        // Never into itself.
        assert!(!seq.move_to_folder(&[top].into(), Some(inner)));
        seq.remove_folders(&[inner].into());
        assert_eq!(seq.binding(a).unwrap().folder, Some(top));
        let loaded = Sequence::from_json(seq.to_json().unwrap().as_bytes()).unwrap();
        assert_eq!(loaded, seq);
        seq.remove_bindings(&[a].into());
        assert!(seq.folder(own).is_none());
    }

    #[test]
    fn a_cycle_in_a_file_is_cut() {
        let (mut seq, ..) = sequence();
        let one = seq.add_folder("1", None, None);
        let two = seq.add_folder("2", Some(one), None);
        seq.folders[0].parent = Some(two);
        seq.normalize_folders();
        assert!(seq.folders.iter().any(|f| f.parent.is_none()));
    }

    #[test]
    fn solo_keeps_only_what_is_in_it() {
        let (mut seq, a, b, track) = sequence();
        let other = seq.add_track(b, TrackData::Events(Vec::new()));
        let folder = seq.add_folder("F", None, None);
        seq.move_to_folder(&[b].into(), Some(folder));
        assert!(seq.silenced_by(&BTreeSet::new()).is_empty());
        assert_eq!(seq.silenced_by(&[folder].into()), [track].into());
        assert_eq!(seq.silenced_by(&[a].into()), [other].into());
        seq.mute_all_but(&[track].into());
        assert!(seq.track(other).unwrap().muted && !seq.track(track).unwrap().muted);
    }
}
