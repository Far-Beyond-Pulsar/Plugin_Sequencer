//! Clips and subtitles of the previewed frame: what the director does in a
//! game, against the open level.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

use engine_backend::scene::SharedScene;
use pulsar_scenedb::World;
use pulsar_timeline::EvalMode;
use sequencer_format::{Id, Sequence, Target, Tick, WORLD_BINDING};
use sequencer_runtime::clip_stage;
use sequencer_runtime::director::ClipCall;

/// The play id of a preview's clips: counted down from the top, apart from a
/// game's.
fn next_play() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(u64::MAX);
    NEXT.fetch_sub(1, Ordering::Relaxed)
}

pub(super) struct Media {
    play: u64,
    /// The driver of each live clip.
    clips: BTreeMap<Id, String>,
    lines: BTreeSet<Id>,
    /// Drivers that failed, already logged.
    reported: BTreeSet<String>,
}

impl Default for Media {
    fn default() -> Self {
        Self {
            play: next_play(),
            clips: BTreeMap::new(),
            lines: BTreeSet::new(),
            reported: BTreeSet::new(),
        }
    }
}

/// The object `binding` poses; `spawned` names the preview's own of a
/// spawned binding.
pub(super) fn object(
    sequence: &Sequence,
    binding: Id,
    spawned: &impl Fn(Id) -> String,
) -> Option<String> {
    match &sequence.binding(binding)?.target {
        Target::Object(id) => Some(id.clone()),
        Target::Role { default } => default.clone(),
        Target::Spawned(_) => Some(spawned(binding)),
    }
}

impl Media {
    pub(super) fn is_live(&self) -> bool {
        !self.clips.is_empty() || !self.lines.is_empty()
    }

    /// Sample what is under `t`; `playing` is whether the playhead runs.
    pub(super) fn apply(
        &mut self,
        scene: &SharedScene,
        sequence: &Sequence,
        t: Tick,
        playing: bool,
        speed: f64,
        spawned: impl Fn(Id) -> String,
    ) {
        let (mode, speed) = if playing {
            (EvalMode::Playing, speed)
        } else {
            (EvalMode::Scrubbing, 0.0)
        };
        let mut calls: BTreeMap<&str, Vec<ClipCall>> = BTreeMap::new();
        let mut live = BTreeMap::new();
        for active in sequence.clips_at(t) {
            let object = if active.binding == WORLD_BINDING {
                None
            } else {
                match object(sequence, active.binding, &spawned) {
                    Some(object) => Some(object),
                    None => continue,
                }
            };
            live.insert(active.clip.id, active.driver.to_owned());
            calls.entry(active.driver).or_default().push(ClipCall {
                key: (self.play, active.clip.id),
                object,
                asset: active.clip.asset.clone(),
                local_time: active.local_time,
                looping: active.clip.looping,
                weight: active.weight,
                rate: (active.clip.rate() * speed) as f32,
            });
        }
        let gone: Vec<(String, Id)> = self
            .clips
            .iter()
            .filter(|(clip, driver)| live.get(*clip) != Some(*driver))
            .map(|(clip, driver)| (driver.clone(), *clip))
            .collect();
        let lines = sequence.subtitles_at(t);
        if calls.is_empty() && lines.is_empty() && !self.is_live() {
            return;
        }
        let mut scene = scene.write();
        let world = &mut scene.world;
        for (driver, clip) in gone {
            clip_stage::release(world, &driver, &[(self.play, clip)]);
        }
        self.clips = live;
        for (driver, calls) in calls {
            if let Err(error) = clip_stage::evaluate(world, driver, &calls, mode) {
                if self.reported.insert(driver.to_owned()) {
                    tracing::warn!("sequencer preview: {error}");
                }
            }
        }
        let now: BTreeSet<Id> = lines.iter().map(|l| l.id).collect();
        for gone in self.lines.difference(&now) {
            clip_stage::subtitle(world, (self.play, *gone), None);
        }
        for line in lines {
            clip_stage::subtitle(world, (self.play, line.id), Some(line));
        }
        self.lines = now;
    }

    pub(super) fn release(&mut self, world: &mut World) {
        for (clip, driver) in std::mem::take(&mut self.clips) {
            clip_stage::release(world, &driver, &[(self.play, clip)]);
        }
        for line in std::mem::take(&mut self.lines) {
            clip_stage::subtitle(world, (self.play, line), None);
        }
    }
}
