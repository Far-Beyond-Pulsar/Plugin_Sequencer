//! The `.sequence` asset: what a sequence drives, when, and how it behaves
//! when played. Pure data, no engine or UI dependency.
//!
//! Time is in [ticks](TICKS_PER_SECOND), so changing the display rate moves no
//! key. A track names its target by binding, component class and property;
//! nothing here knows any component.

mod clipboard;
mod edit;
mod eval;
mod folders;
mod migrate;
mod nest;
mod pose;
mod retime;
mod value;

use serde::{Deserialize, Serialize};

pub use clipboard::{
    Clip, ClipObject, ClipShot, ClipTrack, Onto, Pasted, Picked, CLIP_KIND, CLIP_VERSION,
};
pub use eval::{evaluate, PropertyValue};
pub use folders::{Folder, FOLDER_COLORS};
pub use nest::MAX_DEPTH;
pub use pose::{Posed, Values};
pub use value::Value;

pub const EXTENSION: &str = "sequence";
pub const VERSION: u32 = 2;
/// Divisible by 24, 25, 30, 48, 50, 60, 100 and 120 frames a second.
pub const TICKS_PER_SECOND: i64 = 48_000;

/// A time or length in ticks.
pub type Tick = i64;
/// Identifies a binding, track, key, shot or marker within one sequence.
pub type Id = u32;

/// The component name that means the object's own transform.
pub const TRANSFORM: &str = "Transform";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sequence {
    pub version: u32,
    pub name: String,
    /// Frames a second shown and snapped to.
    pub fps: u32,
    pub duration: Tick,
    /// The level its objects are in (project path). Chosen freely while the
    /// sequence is empty, fixed once it has content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    #[serde(default)]
    pub settings: PlaySettings,
    #[serde(default)]
    pub bindings: Vec<Binding>,
    #[serde(default)]
    pub tracks: Vec<Track>,
    /// Camera cuts, sorted and covering `[0, duration]`; empty when the
    /// sequence does not take the camera.
    #[serde(default)]
    pub shots: Vec<Shot>,
    #[serde(default)]
    pub markers: Vec<Marker>,
    /// Other sequences played inside this one.
    #[serde(default)]
    pub subsequences: Vec<SubSequence>,
    /// Groups of the track list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<Folder>,
    #[serde(default)]
    next_id: Id,
}

/// How the sequence behaves when played. A play call may override these.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlaySettings {
    /// Runs alongside other sequences instead of replacing the exclusive one.
    pub layered: bool,
    /// Whether a later exclusive sequence may replace this one.
    pub interruptible: bool,
    pub looping: bool,
    pub rate: f64,
    /// Put driven properties back at the end instead of leaving the last values.
    pub restore_at_end: bool,
    pub skippable: bool,
}

impl Default for PlaySettings {
    fn default() -> Self {
        Self {
            layered: false,
            interruptible: true,
            looping: false,
            rate: 1.0,
            restore_at_end: false,
            skippable: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    pub id: Id,
    pub name: String,
    pub target: Target,
    /// The folder of the track list it is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<Id>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Target {
    /// An existing object, by stable id.
    Object(String),
    /// A named slot the play call fills; `default` is used when it does not.
    Role { default: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: Id,
    pub binding: Id,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub locked: bool,
    /// The span the track acts in; `None` is all of the sequence. Set on the
    /// tracks of a flattened sub-sequence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<(Tick, Tick)>,
    /// The folder of its object's tracks it is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<Id>,
    pub data: TrackData,
}

impl Track {
    pub fn active_at(&self, t: Tick) -> bool {
        self.window.is_none_or(|(from, to)| t >= from && t <= to)
    }
}

/// A sequence file played from `start` of this one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubSequence {
    pub id: Id,
    /// Project path.
    pub path: String,
    pub start: Tick,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum TrackData {
    /// A property of the bound object's `component` (or of its [`TRANSFORM`]).
    Property {
        component: String,
        property: String,
        keys: Vec<Key>,
    },
    /// Methods called on the bound object's components.
    Events(Vec<EventKey>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Interp {
    Step,
    Linear,
    /// Smooth through the key.
    #[default]
    Auto,
    /// Flat tangents.
    Ease,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Key {
    pub id: Id,
    pub t: Tick,
    pub value: Value,
    /// Shape of the segment leaving this key.
    #[serde(default)]
    pub interp: Interp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventKey {
    pub id: Id,
    pub t: Tick,
    pub component: String,
    pub method: String,
    /// Also fired when the sequence is skipped or interrupted past it: for
    /// events the game depends on.
    #[serde(default)]
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Shot {
    pub id: Id,
    pub start: Tick,
    /// The camera object's binding.
    pub camera: Id,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub id: Id,
    pub t: Tick,
    pub name: String,
}

impl Sequence {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            version: VERSION,
            name: name.into(),
            fps: 24,
            duration: 10 * TICKS_PER_SECOND,
            settings: PlaySettings::default(),
            bindings: Vec::new(),
            tracks: Vec::new(),
            shots: Vec::new(),
            markers: Vec::new(),
            subsequences: Vec::new(),
            folders: Vec::new(),
            level: None,
            next_id: 0,
        }
    }

    /// Read a file of this version or an older one.
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let mut document = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        migrate::upgrade(&mut document)?;
        let mut sequence: Self = serde_json::from_value(document).map_err(|e| e.to_string())?;
        sequence.normalize();
        Ok(sequence)
    }

    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|e| e.to_string())
    }

    /// Restore the ordering and id invariants of a hand-edited file.
    fn normalize(&mut self) {
        self.fps = self.fps.max(1);
        self.duration = self.duration.max(1);
        for track in &mut self.tracks {
            match &mut track.data {
                TrackData::Property { keys, .. } => keys.sort_by_key(|k| k.t),
                TrackData::Events(events) => events.sort_by_key(|e| e.t),
            }
        }
        self.shots.sort_by_key(|s| s.start);
        if let Some(first) = self.shots.first_mut() {
            first.start = 0;
        }
        self.markers.sort_by_key(|m| m.t);
        self.next_id = self.next_id.max(self.highest_id());
        self.normalize_folders();
    }

    fn highest_id(&self) -> Id {
        let keys = self.tracks.iter().flat_map(|t| match &t.data {
            TrackData::Property { keys, .. } => keys.iter().map(|k| k.id).collect::<Vec<_>>(),
            TrackData::Events(events) => events.iter().map(|e| e.id).collect(),
        });
        self.bindings
            .iter()
            .map(|b| b.id)
            .chain(self.tracks.iter().map(|t| t.id))
            .chain(self.shots.iter().map(|s| s.id))
            .chain(self.markers.iter().map(|m| m.id))
            .chain(self.subsequences.iter().map(|s| s.id))
            .chain(self.folders.iter().map(|f| f.id))
            .chain(keys)
            .max()
            .unwrap_or(0)
    }

    pub fn alloc_id(&mut self) -> Id {
        self.next_id += 1;
        self.next_id
    }

    pub fn binding(&self, id: Id) -> Option<&Binding> {
        self.bindings.iter().find(|b| b.id == id)
    }

    pub fn track(&self, id: Id) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }

    /// Whether nothing has been put in it yet.
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
            && self.tracks.is_empty()
            && self.shots.is_empty()
            && self.markers.is_empty()
            && self.subsequences.is_empty()
            && self.folders.is_empty()
    }

    /// Whether the level can no longer be changed.
    pub fn level_locked(&self) -> bool {
        self.level.is_some() && !self.is_empty()
    }

    /// Choose the level, unless content has fixed it.
    pub fn set_level(&mut self, level: impl Into<String>) -> bool {
        if self.level_locked() {
            return false;
        }
        self.level = Some(level.into());
        true
    }

    pub fn ticks_per_frame(&self) -> Tick {
        TICKS_PER_SECOND / i64::from(self.fps.max(1))
    }

    pub fn snap(&self, t: Tick) -> Tick {
        nearest_frame(t, self.ticks_per_frame())
    }

    /// `HH:MM:SS:FF`.
    pub fn timecode(&self, t: Tick) -> String {
        let fps = i64::from(self.fps.max(1));
        let sign = if t < 0 { "-" } else { "" };
        let frames = (t.abs() + self.ticks_per_frame() / 2) / self.ticks_per_frame();
        let s = frames / fps;
        format!(
            "{sign}{:02}:{:02}:{:02}:{:02}",
            s / 3600,
            (s / 60) % 60,
            s % 60,
            frames % fps
        )
    }

    /// The shot showing at `t`.
    pub fn shot_at(&self, t: Tick) -> Option<&Shot> {
        let index = self.shots.partition_point(|s| s.start <= t);
        self.shots.get(index.saturating_sub(1))
    }

    pub fn shot_end(&self, index: usize) -> Tick {
        self.shots.get(index + 1).map_or(self.duration, |s| s.start)
    }
}

/// `t` on the grid of frames `frame` ticks long.
fn nearest_frame(t: Tick, frame: Tick) -> Tick {
    (t + frame / 2).div_euclid(frame) * frame
}

pub fn seconds_to_ticks(seconds: f64) -> Tick {
    (seconds * TICKS_PER_SECOND as f64).round() as Tick
}

pub fn ticks_to_seconds(ticks: Tick) -> f64 {
    ticks as f64 / TICKS_PER_SECOND as f64
}

#[cfg(test)]
mod tests;
