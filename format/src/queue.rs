//! The render queue asset (`.renderqueue`): the movies to render, one after
//! the other. Pure data; the editor turns an entry into a render job.

use serde::{Deserialize, Serialize};

pub const QUEUE_EXTENSION: &str = "renderqueue";
const QUEUE_VERSION: u32 = 1;

/// How a picture is made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    /// Small and quick, to look at timing.
    Draft,
    /// The level's pipeline at full size, with motion blur.
    #[default]
    Final,
    /// The reference path tracer, converged.
    PathTraced,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Draft, Quality::Final, Quality::PathTraced];

    pub fn label(self) -> &'static str {
        match self {
            Self::Draft => "Draft",
            Self::Final => "Final",
            Self::PathTraced => "Path traced",
        }
    }
}

/// One movie of the queue.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RenderEntry {
    /// The `.sequence` file, project-relative.
    pub sequence: String,
    /// The folder the files go into, project-relative or absolute.
    pub output: String,
    pub enabled: bool,
    pub quality: Quality,
    pub width: u32,
    pub height: u32,
    /// Frames a second; 0 takes the sequence's.
    pub fps: u32,
    pub first_frame: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_frame: Option<u64>,
    /// Moments a frame is drawn at (motion blur and anti-aliasing).
    pub samples: u32,
    /// Paths traced for each pixel of a moment, for [`Quality::PathTraced`].
    pub paths_per_pixel: u32,
    pub exr: bool,
    pub video: bool,
    pub audio: bool,
    pub overwrite: bool,
}

impl Default for RenderEntry {
    fn default() -> Self {
        let mut entry = Self {
            sequence: String::new(),
            output: String::new(),
            enabled: true,
            quality: Quality::Final,
            width: 0,
            height: 0,
            fps: 0,
            first_frame: 0,
            last_frame: None,
            samples: 1,
            paths_per_pixel: 0,
            exr: false,
            video: false,
            audio: true,
            overwrite: false,
        };
        entry.set_quality(Quality::Final);
        entry
    }
}

impl RenderEntry {
    /// An entry for the sequence file `sequence`, writing to
    /// `Renders/<its stem>`.
    pub fn new(sequence: impl Into<String>) -> Self {
        let sequence = sequence.into().replace('\\', "/");
        let mut entry = Self {
            sequence,
            ..Self::default()
        };
        entry.output = format!("Renders/{}", entry.name());
        entry
    }

    /// The files' stem: the sequence file's.
    pub fn name(&self) -> String {
        let file = self.sequence.rsplit(['/', '\\']).next().unwrap_or_default();
        let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem);
        if stem.is_empty() {
            "movie".into()
        } else {
            stem.to_owned()
        }
    }

    /// The size and sampling of `quality`; the rest stays.
    pub fn set_quality(&mut self, quality: Quality) {
        self.quality = quality;
        (self.width, self.height, self.samples, self.paths_per_pixel) = match quality {
            Quality::Draft => (1280, 720, 1, 0),
            Quality::Final => (1920, 1080, 8, 0),
            Quality::PathTraced => (1920, 1080, 4, 256),
        };
    }

    /// Why it cannot be rendered, if it cannot.
    pub fn check(&self) -> Result<(), String> {
        if !self.sequence.ends_with(".sequence") {
            return Err("an entry needs a .sequence file".into());
        }
        if self.output.is_empty() {
            return Err(format!("{}: no output folder", self.sequence));
        }
        if self.quality == Quality::PathTraced && !(1..=65536).contains(&self.paths_per_pixel) {
            return Err(format!("{}: paths_per_pixel is 1 to 65536", self.sequence));
        }
        Ok(())
    }
}

/// See the module.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderQueue {
    pub version: u32,
    pub entries: Vec<RenderEntry>,
}

impl Default for RenderQueue {
    fn default() -> Self {
        Self {
            version: QUEUE_VERSION,
            entries: Vec::new(),
        }
    }
}

impl RenderQueue {
    /// Read a queue file; an empty one (or `{}`) is an empty queue.
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        if bytes.trim_ascii().is_empty() {
            return Ok(Self::default());
        }
        let queue: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if queue.version > QUEUE_VERSION {
            return Err(format!("a newer render queue (version {})", queue.version));
        }
        Ok(queue)
    }

    pub fn to_json(&self) -> Result<String, String> {
        serde_json::to_string_pretty(self).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_named_after_its_sequence_and_round_trips() {
        let mut queue = RenderQueue::default();
        queue.entries.push(RenderEntry::new("cine\\intro.sequence"));
        let entry = &queue.entries[0];
        assert_eq!(entry.sequence, "cine/intro.sequence");
        assert_eq!(
            (entry.name().as_str(), entry.output.as_str()),
            ("intro", "Renders/intro")
        );
        assert!(entry.check().is_ok());
        let again = RenderQueue::from_json(queue.to_json().unwrap().as_bytes()).unwrap();
        assert_eq!(again, queue);
        assert_eq!(RenderQueue::from_json(b"").unwrap(), RenderQueue::default());
        assert_eq!(
            RenderQueue::from_json(b"{}").unwrap(),
            RenderQueue::default()
        );
        assert!(RenderQueue::from_json(br#"{"version":9}"#).is_err());
    }

    #[test]
    fn a_quality_sets_the_picture_and_leaves_the_rest() {
        let mut entry = RenderEntry::new("a.sequence");
        entry.exr = true;
        entry.set_quality(Quality::PathTraced);
        assert!(entry.exr && entry.paths_per_pixel > 0);
        entry.paths_per_pixel = 0;
        assert!(entry.check().is_err());
        entry.set_quality(Quality::Draft);
        assert_eq!((entry.width, entry.samples), (1280, 1));
        assert!(entry.check().is_ok());
    }
}
