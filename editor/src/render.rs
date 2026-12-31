//! The render queue as movies: each entry becomes the job of its sequence.
//! Starting, watching and stopping them is [`ui_build::movie`].

use std::path::{Path, PathBuf};

use helio_pass_reference::{ReferenceSettings, REFERENCE_VIEW};
use pulsar_movie::MovieJob;
use sequencer_format::{Quality, RenderEntry, Sequence};
use ui_build::movie::{Render, Renders};

/// The queue's renders.
pub static RENDERS: Renders = Renders::new("sequencer");

/// The job of `entry`, whose sequence is `sequence`. Its file goes into the
/// output folder, so the job's own output is that folder.
pub fn job(entry: &RenderEntry, sequence: &Sequence) -> Result<MovieJob, String> {
    entry.check()?;
    let fps = if entry.fps == 0 {
        sequence.fps
    } else {
        entry.fps
    };
    let (debug_view, draws) = match entry.quality {
        Quality::PathTraced => {
            // The tracer's own amount of work a frame, unless the project
            // changed it: then a moment gets more or fewer paths.
            let per_frame = u64::from(ReferenceSettings::default().paths_per_frame.max(1));
            let paths =
                u64::from(entry.paths_per_pixel) * u64::from(entry.width) * u64::from(entry.height);
            (
                Some(REFERENCE_VIEW),
                paths.div_ceil(per_frame).clamp(1, 65536) as u32,
            )
        }
        Quality::Draft | Quality::Final => (None, 1),
    };
    let mut value = serde_json::json!({
        "driver": sequencer_runtime::movie::DRIVER_ID,
        "driver_input": { "sequence": entry.sequence },
        "output": ".",
        "name": entry.name(),
        "width": entry.width,
        "height": entry.height,
        "frame_rate": { "numerator": fps },
        "first_frame": entry.first_frame,
        "samples": entry.samples,
        "exr": entry.exr,
        "video": entry.video,
        "audio": entry.audio,
        "overwrite": entry.overwrite,
        "draws_per_moment": draws,
    });
    if let Some(level) = &sequence.level {
        value["level"] = serde_json::json!(level);
    }
    if let Some(last) = entry.last_frame {
        value["last_frame"] = serde_json::json!(last);
    }
    if let Some(view) = debug_view {
        value["debug_view"] = serde_json::json!(view);
    }
    let job: MovieJob = serde_json::from_value(value).map_err(|e| e.to_string())?;
    job.check()
        .map_err(|e| format!("{}: {e}", entry.sequence))?;
    Ok(job)
}

/// Where the files of `entry` go.
pub fn output_folder(project: &Path, entry: &RenderEntry) -> PathBuf {
    project.join(&entry.output)
}

/// Render the enabled entries, one after the other, in an editor task.
pub fn start(project: PathBuf, entries: Vec<RenderEntry>) -> Result<usize, String> {
    let entries: Vec<RenderEntry> = entries.into_iter().filter(|e| e.enabled).collect();
    if entries.is_empty() {
        return Err("the render queue has no enabled entry".into());
    }
    let mut renders = Vec::new();
    for entry in entries {
        entry.check()?;
        renders.push(Render {
            name: entry.name(),
            folder: output_folder(&project, &entry),
            job: Box::new(move || {
                let sequence = sequencer_runtime::session::read(&entry.sequence)
                    .map_err(|e| format!("{}: {e}", entry.sequence))?;
                job(&entry, &sequence)
            }),
            // The frames stay: a render that was stopped goes on from them.
            end: None,
        });
    }
    RENDERS.start(project, renders)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sequence() -> Sequence {
        let mut sequence = Sequence::new("s");
        sequence.fps = 30;
        sequence.level = Some("levels/a.level".into());
        sequence
    }

    #[test]
    fn an_entry_becomes_a_job_of_the_sequence() {
        let mut entry = RenderEntry::new("cine/intro.sequence");
        let made = job(&entry, &sequence()).unwrap();
        assert_eq!(made.level.as_deref(), Some("levels/a.level"));
        assert_eq!(made.frame_rate.numerator, 30);
        assert_eq!(made.driver, sequencer_runtime::movie::DRIVER_ID);
        assert_eq!(made.name, "intro");
        assert_eq!((made.debug_view, made.draws_per_moment), (None, 1));
        assert!(made.audio);
        entry.fps = 24;
        entry.video = true;
        entry.width = 1001;
        assert!(job(&entry, &sequence()).is_err(), "video needs even sides");
    }

    #[test]
    fn a_path_traced_entry_draws_until_each_pixel_has_its_paths() {
        let mut entry = RenderEntry::new("a.sequence");
        entry.set_quality(Quality::PathTraced);
        let made = job(&entry, &sequence()).unwrap();
        assert_eq!(made.debug_view, Some(REFERENCE_VIEW));
        let per_frame = u64::from(ReferenceSettings::default().paths_per_frame);
        assert_eq!(
            u64::from(made.draws_per_moment),
            (256 * 1920 * 1080_u64).div_ceil(per_frame)
        );
    }

    #[test]
    fn an_empty_queue_starts_nothing() {
        let mut off = RenderEntry::new("a.sequence");
        off.enabled = false;
        assert!(start(PathBuf::from("."), vec![off]).is_err());
    }
}
