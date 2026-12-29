//! The open sequence: edits with undo, the playhead, selection and saving.

use std::collections::BTreeMap;
use std::path::PathBuf;

use engine_backend::scene::SharedScene;

use sequencer_format::{History, Id, Sequence, Target, Tick, TICKS_PER_SECOND};

use crate::level::{self, Preview, ViewportLook};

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

pub struct Model {
    pub path: PathBuf,
    pub sequence: Sequence,
    pub time: Tick,
    pub playing: bool,
    /// The editor's own playback.
    pub looping: bool,
    pub speed: f64,
    pub snap: bool,
    pub selected: Vec<Id>,
    pub selected_shot: Option<usize>,
    /// Posing the level as the playhead moves.
    pub previewing: bool,
    /// The last thing worth telling the user.
    pub status: String,
    pub dirty: bool,
    history: History,
    /// The sub-sequence files, as last read.
    nested: Nested,
    /// The sequence with those copied in, when it has any: what play shows.
    /// Never saved.
    flat: Option<Sequence>,
    revision: u64,
    posed: Option<(u64, Tick)>,
    preview: Preview,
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
        let sequence = Sequence::new(name_of(&path));
        Self {
            path,
            sequence,
            time: 0,
            playing: false,
            looping: true,
            speed: 1.0,
            snap: true,
            selected: Vec::new(),
            selected_shot: None,
            previewing: true,
            loading: true,
            unreadable: false,
            status: "Opening…".into(),
            dirty: false,
            history: History::default(),
            nested: Nested::new(),
            flat: None,
            revision: 0,
            posed: None,
            preview: Preview::default(),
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
                Ok(sequence) => self.sequence = sequence,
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

    fn refresh_flat(&mut self) {
        if self.sequence.subsequences.is_empty() {
            self.flat = None;
            return;
        }
        let nested = &self.nested;
        let (flat, problems) = self.sequence.flatten(&mut |path| {
            nested
                .get(path)
                .cloned()
                .unwrap_or_else(|| Err("not read yet".into()))
        });
        if !problems.is_empty() && !self.loading {
            self.status = format!("Sub-sequence {}", problems.join("; "));
        }
        self.flat = Some(flat);
    }

    /// The sequence as it plays, sub-sequences included: what the preview
    /// shows. Edits and saves go to [`Self::sequence`].
    pub fn shown(&self) -> &Sequence {
        self.flat.as_ref().unwrap_or(&self.sequence)
    }

    /// Remember the sequence before an edit.
    pub fn checkpoint(&mut self) {
        self.history.checkpoint(&self.sequence);
    }

    /// Forget a checkpoint whose edit changed nothing.
    pub fn drop_unchanged_checkpoint(&mut self) {
        self.history.drop_unchanged(&self.sequence);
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

    /// One undoable edit.
    pub fn edit(&mut self, edit: impl FnOnce(&mut Sequence)) {
        self.checkpoint();
        edit(&mut self.sequence);
        // The first content fixes the level it was made in.
        if self.sequence.level.is_none() && !self.sequence.is_empty() {
            self.sequence.level = level::open_path();
        }
        if !self.history.drop_unchanged(&self.sequence) {
            self.changed();
        }
    }

    pub fn undo(&mut self) {
        if self.history.undo(&mut self.sequence) {
            self.selected.clear();
            self.selected_shot = None;
            self.changed();
        }
    }

    pub fn redo(&mut self) {
        if self.history.redo(&mut self.sequence) {
            self.selected.clear();
            self.selected_shot = None;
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
        let at = (self.revision, self.time);
        if self.posed == Some(at) && !self.viewport.waiting() {
            return;
        }
        let shown = self.flat.as_ref().unwrap_or(&self.sequence);
        self.preview.apply(&scene, shown, self.time);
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
