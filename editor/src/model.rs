//! The open sequence: edits with undo, the playhead, selection and saving.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use engine_backend::scene::SharedScene;

use plugin_editor_api::{History, UndoEntry};
use sequencer_format::{Id, Sequence, Target, Tick, TrackData, TICKS_PER_SECOND};

use crate::level::{self, Preview, ViewportLook};
use crate::selection::Selection;

/// The sub-sequence files of a sequence, by project path.
pub type Nested = BTreeMap<String, Result<Sequence, String>>;

/// Read every file `sequence` nests, through `read`.
pub fn read_nested(sequence: &Sequence, read: impl Fn(&str) -> Result<Sequence, String>) -> Nested {
    let mut found = Nested::new();
    sequence.flatten(&mut |path| {
        found
            .entry(path.to_owned())
            .or_insert_with(|| read(path))
            .clone()
    });
    found
}

/// How many edits can be undone.
const UNDO_STEPS: usize = 200;

/// One undoable edit: the sequence on the other side of it (before it while it
/// can be undone, after it while it can be redone) and the selection on both.
struct Step {
    other: Arc<Sequence>,
    before: Arc<Selection>,
    after: Arc<Selection>,
}

impl UndoEntry for Step {
    fn bytes(&self) -> usize {
        self.other
            .tracks
            .iter()
            .map(|track| match &track.data {
                TrackData::Property { keys, .. } => std::mem::size_of_val(keys.as_slice()),
                TrackData::Events(events) => std::mem::size_of_val(events.as_slice()),
                TrackData::Clips { clips, .. } => std::mem::size_of_val(clips.as_slice()),
                TrackData::Subtitles(lines) => std::mem::size_of_val(lines.as_slice()),
            })
            .sum()
    }
}

pub struct Model {
    pub path: PathBuf,
    /// Shared with the views and the history: an edit copies it first
    /// ([`Arc::make_mut`]).
    pub sequence: Arc<Sequence>,
    pub time: Tick,
    pub playing: bool,
    /// The editor's own playback.
    pub looping: bool,
    pub speed: f64,
    pub snap: bool,
    pub selection: Arc<Selection>,
    /// Posing the level as the playhead moves.
    pub previewing: bool,
    /// The last thing worth telling the user.
    pub status: String,
    pub dirty: bool,
    history: History<Step>,
    /// The sequence and selection before the edit now being made.
    pending: Option<(Arc<Sequence>, Arc<Selection>)>,
    /// The open groups ([`Self::begin_group`]).
    groups: u32,
    /// The sub-sequence files, as last read.
    nested: Nested,
    /// The sequence with those copied in and solo applied, when either
    /// changes it: what the preview shows. Never saved.
    flat: Option<Arc<Sequence>>,
    /// Objects, tracks and folders soloed here. Not saved.
    pub solo: BTreeSet<Id>,
    /// The tracks solo silences.
    pub silenced: Arc<BTreeSet<Id>>,
    revision: u64,
    /// Revision, time and whether playing: pausing poses once more, so clips
    /// are told they stand still.
    posed: Option<(u64, Tick, bool)>,
    preview: Preview,
    /// The bindings a take records, which the preview leaves alone.
    held_out: BTreeSet<Id>,
    /// The preview's objects of the spawned bindings.
    spawn_ids: BTreeMap<Id, String>,
    /// Looking through the cut camera in the viewport.
    pub looking: bool,
    viewport: ViewportLook,
    /// The file is still being read: nothing is edited or saved yet.
    pub loading: bool,
    /// A file that did not parse is not overwritten.
    unreadable: bool,
}

impl Model {
    /// A sequence still being read from `path`; [`Self::loaded`] fills it in.
    pub fn opening(path: PathBuf) -> Self {
        let sequence = Arc::new(Sequence::new(name_of(&path)));
        Self {
            path,
            sequence,
            time: 0,
            playing: false,
            looping: true,
            speed: 1.0,
            snap: true,
            selection: Arc::default(),
            previewing: true,
            loading: true,
            unreadable: false,
            status: "Opening…".into(),
            dirty: false,
            history: History::with_capacity(UNDO_STEPS),
            pending: None,
            groups: 0,
            nested: Nested::new(),
            flat: None,
            solo: BTreeSet::new(),
            silenced: Arc::default(),
            revision: 0,
            posed: None,
            preview: Preview::default(),
            held_out: BTreeSet::new(),
            spawn_ids: BTreeMap::new(),
            looking: false,
            viewport: ViewportLook::default(),
        }
    }

    /// The file's bytes arrived, with the files it nests; an empty or
    /// missing file is a new sequence.
    pub fn loaded(&mut self, bytes: &[u8], nested: Nested) {
        self.loading = false;
        self.status.clear();
        // An untouched new file holds only the placeholder.
        let blank = matches!(bytes.trim_ascii(), b"" | b"{}");
        if !blank {
            match Sequence::from_json(bytes) {
                Ok(sequence) => self.sequence = Arc::new(sequence),
                Err(error) => {
                    self.unreadable = true;
                    self.status = format!("Could not read this file: {error}");
                }
            }
        }
        self.set_nested(nested);
    }

    /// The sub-sequence files were read again.
    pub fn set_nested(&mut self, nested: Nested) {
        self.nested = nested;
        self.refresh_flat();
        // Poses and pictures are of the old content.
        self.revision += 1;
        self.posed = None;
    }

    /// Solo or unsolo an object, track or folder.
    pub fn toggle_solo(&mut self, id: Id) {
        if !self.solo.remove(&id) {
            self.solo.insert(id);
        }
        self.solo_changed();
    }

    pub fn clear_solo(&mut self) {
        self.solo.clear();
        self.solo_changed();
    }

    fn solo_changed(&mut self) {
        self.refresh_flat();
        self.revision += 1;
        self.posed = None;
    }

    fn refresh_flat(&mut self) {
        self.flatten_shown();
        let preview = &self.preview;
        let shown = self.flat.as_deref().unwrap_or(&self.sequence);
        self.spawn_ids = shown
            .bindings
            .iter()
            .filter(|b| matches!(b.target, Target::Spawned(_)))
            .map(|b| (b.id, preview.spawn_id(b.id)))
            .collect();
    }

    fn flatten_shown(&mut self) {
        let sequence = &self.sequence;
        self.solo.retain(|id| {
            sequence.track(*id).is_some()
                || sequence.binding(*id).is_some()
                || sequence.folder(*id).is_some()
        });
        self.silenced = Arc::new(sequence.silenced_by(&self.solo));
        if sequence.subsequences.is_empty() {
            self.flat = (!self.solo.is_empty()).then(|| {
                let mut shown = Sequence::clone(sequence);
                shown.mute_all_but(&self.solo);
                Arc::new(shown)
            });
            return;
        }
        let nested = &self.nested;
        let (mut flat, problems) = self.sequence.flatten(&mut |path| {
            nested
                .get(path)
                .cloned()
                .unwrap_or_else(|| Err("not read yet".into()))
        });
        if !problems.is_empty() && !self.loading {
            self.status = format!("Sub-sequence {}", problems.join("; "));
        }
        flat.mute_all_but(&self.solo);
        self.flat = Some(Arc::new(flat));
    }

    /// The sequence as it plays, sub-sequences included: what the preview
    /// shows. Edits and saves go to [`Self::sequence`].
    pub fn shown(&self) -> &Sequence {
        self.flat.as_deref().unwrap_or(&self.sequence)
    }

    /// The length of a nested file, once read.
    pub fn child_duration(&self, path: &str) -> Option<Tick> {
        self.nested
            .get(path)
            .and_then(|read| read.as_ref().ok())
            .map(|child| child.duration)
    }

    /// Whether a sub-sequence plays a file that has not been read: one just
    /// added, or another take.
    pub fn unread_nested(&self) -> bool {
        !self.loading
            && self
                .sequence
                .subsequences
                .iter()
                .any(|sub| !self.nested.contains_key(&sub.path))
    }

    /// Note that the sequence changed.
    pub fn changed(&mut self) {
        self.revision += 1;
        self.dirty = true;
        self.refresh_flat();
    }

    /// The scene of the sequence's level, while it is open for editing.
    pub fn scene(&self) -> Option<SharedScene> {
        level::scene(self.sequence.level.as_deref())
    }

    /// Start an edit made over several steps (a drag); [`Self::commit`] ends
    /// it as one undo step. Within a group it is part of the group's step.
    pub fn begin(&mut self) {
        if self.groups > 0 {
            return;
        }
        self.commit();
        self.pending = Some((self.sequence.clone(), self.selection.clone()));
    }

    /// End the edit [`Self::begin`] started. One that changed nothing leaves
    /// the history, redo included, as it was.
    pub fn commit(&mut self) {
        if self.groups > 0 {
            return;
        }
        let Some((before, selection)) = self.pending.take() else {
            return;
        };
        if *before == *self.sequence {
            self.sequence = before;
            return;
        }
        self.history.push(Step {
            other: before,
            before: selection,
            after: self.selection.clone(),
        });
    }

    /// Make every edit until the matching [`Self::end_group`] one undo step.
    /// Groups nest.
    pub fn begin_group(&mut self) {
        self.begin();
        self.groups += 1;
    }

    pub fn end_group(&mut self) {
        self.groups -= 1;
        self.commit();
    }

    /// One undoable edit.
    pub fn edit(&mut self, edit: impl FnOnce(&mut Sequence)) {
        self.edit_selecting(|sequence| {
            edit(sequence);
            None
        });
    }

    /// One undoable edit that selects what it made.
    pub fn edit_selecting(&mut self, edit: impl FnOnce(&mut Sequence) -> Option<Selection>) {
        self.begin();
        // In a group the step started before this edit.
        let before = self.sequence.clone();
        let sequence = Arc::make_mut(&mut self.sequence);
        let made = edit(sequence);
        if *sequence != *before {
            // The first content fixes the level it was made in.
            if sequence.level.is_none() && !sequence.is_empty() {
                sequence.level = level::open_path();
            }
            if let Some(made) = made {
                self.selection = Arc::new(made);
            }
            Arc::make_mut(&mut self.selection).retain_existing(&self.sequence);
            self.changed();
        } else {
            self.sequence = before;
        }
        self.commit();
    }

    /// Change the selection.
    pub fn select(&mut self, change: impl FnOnce(&mut Selection)) {
        change(Arc::make_mut(&mut self.selection));
    }

    /// Step back, selection and all.
    pub fn undo(&mut self) {
        self.commit();
        let undone = self.history.undo(|step| {
            std::mem::swap(&mut step.other, &mut self.sequence);
            self.selection = step.before.clone();
            true
        });
        if undone.is_some() {
            self.changed();
        }
    }

    pub fn redo(&mut self) {
        self.commit();
        let redone = self.history.redo(|step| {
            std::mem::swap(&mut step.other, &mut self.sequence);
            self.selection = step.after.clone();
            true
        });
        if redone.is_some() {
            self.changed();
        }
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    pub fn seek(&mut self, t: Tick) {
        let t = if self.snap { self.sequence.snap(t) } else { t };
        self.time = t.clamp(0, self.sequence.duration);
    }

    pub fn step(&mut self, frames: i64) {
        let frame = self.sequence.ticks_per_frame();
        self.seek(self.sequence.snap(self.time) + frames * frame);
    }

    /// Move the playhead by `seconds` of playback.
    pub fn play_for(&mut self, seconds: f64) {
        let t = self.time + (seconds * self.speed * TICKS_PER_SECOND as f64) as Tick;
        let end = self.sequence.duration.max(1);
        if t < end {
            self.time = t;
        } else if self.looping {
            self.time = t % end;
        } else {
            self.time = end;
            self.playing = false;
        }
    }

    /// The sequence's revision and the playhead: what a picture was drawn of.
    pub fn version(&self) -> (u64, Tick) {
        (self.revision, self.time)
    }

    /// The level object a binding poses.
    pub fn object_of(&self, binding: Id) -> Option<&str> {
        match &self.shown().binding(binding)?.target {
            Target::Object(id) => Some(id),
            Target::Role { default } => default.as_deref(),
            // There while the preview has made it.
            Target::Spawned(_) => self.spawn_ids.get(&binding).map(String::as_str),
        }
    }

    /// The camera the sequence shows at the playhead.
    pub fn live_camera(&self) -> Option<Id> {
        self.shown().shot_at(self.time).map(|shot| shot.camera)
    }

    /// Pose the level, if the playhead or the sequence moved since.
    pub fn pose(&mut self) {
        if !self.previewing {
            return;
        }
        let Some(scene) = self.scene() else {
            // In Play, or no level: pose again when it comes back.
            self.posed = None;
            return;
        };
        let at = (self.revision, self.time, self.playing);
        if self.posed == Some(at) && !self.viewport.waiting() && !self.preview.loading() {
            return;
        }
        let shown = self.flat.as_deref().unwrap_or(&self.sequence);
        // What a take records is left as it is dragged.
        let without = (!self.held_out.is_empty()).then(|| {
            let mut shown = shown.clone();
            shown
                .tracks
                .retain(|track| !self.held_out.contains(&track.binding));
            shown
        });
        let shown = without.as_ref().unwrap_or(shown);
        self.preview.apply(&scene, shown, self.time);
        self.preview
            .play_media(&scene, shown, self.time, self.playing, self.speed);
        self.posed = Some(at);
        if self.looking {
            let camera = self
                .live_camera()
                .and_then(|camera| self.object_of(camera))
                .and_then(|id| level::camera_pose(&scene.read().world, id));
            match camera {
                Some(camera) => self.viewport.look(self.sequence.level.as_deref(), camera),
                None => self.viewport.give_back(),
            }
        }
    }

    /// Pose again at the next [`pose`](Self::pose), though nothing moved.
    pub fn repose(&mut self) {
        self.posed = None;
    }

    /// Leave the tracks of `bindings` out of the preview.
    pub fn hold_out(&mut self, bindings: BTreeSet<Id>) {
        self.held_out = bindings;
        self.posed = None;
    }

    /// Whether a spawned object's class is still being read.
    pub fn waiting_for_spawns(&self) -> bool {
        self.previewing && self.preview.loading()
    }

    /// Whether the viewport has yet to say where it was.
    pub fn waiting_for_viewport(&self) -> bool {
        self.looking && self.viewport.waiting()
    }

    pub fn set_looking(&mut self, on: bool) {
        self.looking = on;
        self.posed = None;
        if on {
            self.set_previewing(true);
        } else {
            self.viewport.give_back();
        }
    }

    pub fn set_previewing(&mut self, on: bool) {
        self.previewing = on;
        self.posed = None;
        if !on {
            self.looking = false;
            self.viewport.give_back();
            self.preview.clear();
        }
    }

    /// Whether the sequence shown is the file's, so that it may be written.
    pub fn can_save(&self) -> bool {
        !self.loading && !self.unreadable
    }

    /// The bytes to write, or `None` when there is nothing safe to write.
    /// The caller writes them and reports to [`Self::saved`].
    pub fn start_save(&mut self) -> Option<String> {
        if self.loading {
            return None;
        }
        if self.unreadable {
            self.status = "Not saved: the file could not be read, so it is left as it is".into();
            return None;
        }
        match self.sequence.to_json() {
            Ok(json) => {
                // Edits from here on mark it dirty again.
                self.dirty = false;
                self.status = "Saving…".into();
                Some(json)
            }
            Err(error) => {
                self.status = format!("Could not save: {error}");
                None
            }
        }
    }

    pub fn saved(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => self.status = "Saved".into(),
            Err(error) => {
                self.dirty = true;
                self.status = format!("Could not save: {error}");
            }
        }
    }
}

fn name_of(path: &std::path::Path) -> String {
    path.file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("Sequence")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use sequencer_format::Value;

    use super::*;
    use crate::selection::Kind;

    /// A model with one track keyed once, and that key.
    fn keyed() -> (Model, Id, Id) {
        let mut model = Model::opening(PathBuf::from("a.sequence"));
        model.loaded(b"{}", Nested::new());
        let mut ids = (0, 0);
        model.edit(|s| {
            let binding = s.add_binding("Door", Target::Object("door".into()));
            let track = s.add_track(
                binding,
                TrackData::Property {
                    component: "Transform".into(),
                    property: "rotation".into(),
                    keys: Vec::new(),
                },
            );
            ids = (track, s.set_key(track, 0, Value::Number(1.0)).unwrap());
        });
        (model, ids.0, ids.1)
    }

    #[test]
    fn undo_restores_the_selection_and_redo_the_one_after_the_edit() {
        let (mut model, _, key) = keyed();
        model.select(|s| s.pick(Kind::Key, &[key], false));
        let selected = model.selection.clone();
        let keys = selected.keys.clone();
        model.edit(|s| s.delete_keys(&keys));
        assert!(model.selection.is_empty(), "what is gone is not selected");
        model.select(|s| s.pick(Kind::Track, &[99], false));
        model.undo();
        assert_eq!(model.selection, selected);
        model.redo();
        assert!(model.selection.is_empty());
    }

    #[test]
    fn an_edit_that_changes_nothing_keeps_redo() {
        let (mut model, track, _) = keyed();
        let keyed = model.sequence.clone();
        model.undo();
        assert!(model.sequence.tracks.is_empty());
        // A click on a key: an edit begun, then nothing.
        model.begin();
        model.commit();
        model.edit(|s| s.remove_track(track));
        model.redo();
        assert_eq!(model.sequence, keyed);
        model.undo();
        model.edit(|s| {
            s.add_marker(0, "m");
        });
        assert!(!model.can_redo());
    }

    #[test]
    fn a_drag_is_one_step_and_copies_the_sequence_once() {
        let (mut model, _, key) = keyed();
        model.begin();
        let before = model.sequence.clone();
        let keys = BTreeSet::from([key]);
        for _ in 0..3 {
            Arc::make_mut(&mut model.sequence).move_keys(&keys, 100);
            model.changed();
        }
        model.commit();
        model.undo();
        assert!(Arc::ptr_eq(&model.sequence, &before));
    }

    #[test]
    fn a_group_is_one_step_and_groups_nest() {
        let (mut model, track, _) = keyed();
        let before = model.sequence.clone();
        model.begin_group();
        model.edit(|s| {
            s.add_marker(0, "a");
        });
        model.begin_group();
        model.edit(|s| s.remove_track(track));
        model.end_group();
        // An edit that changes nothing, and a drag, stay part of it.
        model.edit(|_| {});
        model.begin();
        model.commit();
        model.edit(|s| {
            s.add_marker(1, "b");
        });
        model.end_group();
        model.undo();
        assert_eq!(model.sequence, before);
        model.redo();
        assert_eq!(model.sequence.markers.len(), 2);
        assert!(model.sequence.tracks.is_empty());
        // Afterwards each edit is a step of its own again.
        model.edit(|s| {
            s.add_marker(2, "c");
        });
        model.undo();
        assert_eq!(model.sequence.markers.len(), 2);
    }

    #[test]
    fn solo_changes_what_is_shown_and_nothing_that_is_saved() {
        let (mut model, track, _) = keyed();
        let mut other = 0;
        model.edit(|s| {
            let b = s.add_binding("B", Target::Object("b".into()));
            other = s.add_track(b, TrackData::Events(Vec::new()));
        });
        model.dirty = false;
        let saved = model.sequence.clone();
        model.toggle_solo(track);
        assert!(model.shown().track(other).unwrap().muted);
        assert!(!model.shown().track(track).unwrap().muted);
        assert!(Arc::ptr_eq(&saved, &model.sequence) && !model.dirty);
        // Removing what is soloed ends the solo.
        model.edit(|s| s.remove_track(track));
        assert!(model.solo.is_empty());
        assert!(!model.shown().track(other).unwrap().muted);
    }

    #[test]
    fn a_snapshot_is_not_changed_by_a_later_edit() {
        let (mut model, track, _) = keyed();
        let drawn = model.sequence.clone();
        assert!(Arc::ptr_eq(&drawn, &model.sequence));
        model.edit(|s| s.remove_track(track));
        assert_eq!((drawn.tracks.len(), model.sequence.tracks.len()), (1, 0));
    }
}
