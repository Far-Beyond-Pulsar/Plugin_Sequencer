//! Clips and subtitles on a SceneDB world: clips go to the timeline driver of
//! their track, found by name, and lines to the world's presentation.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use pulsar_scene_model::presentation::{self, Subtitle, SubtitleLine};
use pulsar_scene_model::SceneWorldExt;
use pulsar_scenedb::World;
use pulsar_timeline::{ClipKey, ClipSample, EvalMode};
use sequencer_format::{wrap_loop, Id, SubtitleClip};

use crate::director::{ClipCall, PlayId};

/// The lines on screen, kept with their world: each goes when its guard does.
#[derive(Default)]
struct Lines(Mutex<HashMap<(PlayId, Id), SubtitleLine>>);

fn key((player, clip): (PlayId, Id)) -> ClipKey {
    ClipKey {
        player,
        clip: u64::from(clip),
    }
}

pub fn evaluate(
    world: &mut World,
    driver: &str,
    calls: &[ClipCall],
    mode: EvalMode,
) -> Result<(), String> {
    let Some(found) = pulsar_timeline::driver(driver) else {
        return Err(format!(
            "no plugin plays `{driver}` clips; they are skipped"
        ));
    };
    let samples: Vec<ClipSample<'_>> = calls
        .iter()
        .map(|call| {
            let length = call
                .looping
                .then(|| found.driver.length(&call.asset))
                .flatten();
            ClipSample {
                key: key(call.key),
                object: call.object.as_deref().and_then(|id| world.entity_for(id)),
                asset: &call.asset,
                local_time: length.map_or(call.local_time, |l| wrap_loop(call.local_time, l)),
                weight: call.weight,
                rate: call.rate,
                mode,
            }
        })
        .collect();
    found.driver.evaluate(world, &samples);
    Ok(())
}

pub fn release(world: &mut World, driver: &str, keys: &[(PlayId, Id)]) {
    if let Some(found) = pulsar_timeline::driver(driver) {
        let keys: Vec<ClipKey> = keys.iter().copied().map(key).collect();
        found.driver.release(world, &keys);
    }
}

pub fn subtitle(world: &mut World, at: (PlayId, Id), line: Option<&SubtitleClip>) {
    let lines = world.extension::<Lines>();
    let mut lines = lines.0.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(line) = line else {
        lines.remove(&at);
        return;
    };
    let mut shown = Subtitle::new(line.text.clone()).said_by(line.speaker.clone());
    shown.safe_area = line.safe_area;
    match lines.get(&at) {
        Some(held) => held.set(shown),
        None => {
            let held = presentation::of(world).show_subtitle(shown);
            lines.insert(at, held);
        }
    }
}

/// Start reading the assets of `sequence`'s clips, so their first samples are
/// not late.
pub fn preload(sequence: &sequencer_format::Sequence) {
    for track in &sequence.tracks {
        let sequencer_format::TrackData::Clips { driver, clips } = &track.data else {
            continue;
        };
        let Some(found) = pulsar_timeline::driver(driver) else {
            continue;
        };
        for clip in clips {
            found.driver.length(&clip.asset);
        }
    }
}
