//! The sequencer's movie driver: what `--render-movie` plays for a job that
//! names [`DRIVER_ID`].
//!
//! It only starts the play and answers what a player would: the game plays the
//! sequence itself, by the movie's fixed ticks, so loops, branches, time
//! dilation, fades and clips behave as they do in the game. The sequence's cut
//! camera is taken through the view it holds, which the host's camera
//! selection puts above everything else.

use std::collections::{BTreeMap, VecDeque};

use pulsar_movie::{MovieDriver, Pose};
use pulsar_scenedb::{Entity, World};
use sequencer_format::{seconds_to_ticks, Id, Sequence, TICKS_PER_SECOND};
use serde::Deserialize;

use crate::component::SequencePlayerComponent;
use crate::director::{PlayId, PlayOptions};
use crate::session;

/// What a job names (`MovieJob::driver`).
pub const DRIVER_ID: &str = "pulsar.sequencer.sequence";

/// The job's `driver_input`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    /// The `.sequence` file, project-relative.
    sequence: String,
    /// Objects for the sequence's roles, over its own.
    #[serde(default)]
    bindings: BTreeMap<String, String>,
    /// What to pick at each choice marker, in the order they are reached; the
    /// first option where none (or an unknown one) is named.
    #[serde(default)]
    choices: Vec<String>,
}

pub struct SequenceDriver {
    input: Input,
    choices: VecDeque<String>,
    /// The sequence as read, for its length and cuts.
    sequence: Option<Sequence>,
    play: Option<PlayId>,
    started: bool,
    /// The camera binding on air at the last pose.
    camera: Option<Id>,
}

impl SequenceDriver {
    pub fn create(input: &serde_json::Value) -> Result<Box<dyn MovieDriver>, String> {
        let input: Input = serde_json::from_value(input.clone())
            .map_err(|e| format!("`{DRIVER_ID}` needs driver_input.sequence: {e}"))?;
        if input.sequence.is_empty() {
            return Err(format!("`{DRIVER_ID}` needs driver_input.sequence"));
        }
        Ok(Box::new(Self::new(input)))
    }

    fn new(input: Input) -> Self {
        Self {
            choices: input.choices.iter().cloned().collect(),
            input,
            sequence: None,
            play: None,
            started: false,
            camera: None,
        }
    }

    fn start(&mut self, world: &mut World, sequence: Sequence) -> Result<(), String> {
        hold_level_players(world, &self.input.sequence);
        let options = PlayOptions {
            bindings: self.input.bindings.clone(),
            looping: Some(false),
            ..PlayOptions::default()
        };
        let path = self.input.sequence.clone();
        // A render is silent: drivers are told it bakes.
        session::with_playback(world, |p| {
            p.director.set_eval_mode(pulsar_timeline::EvalMode::Baking)
        });
        let play = session::with_playback(world, |p| p.play(&path, options, "the movie render"))?;
        self.play = Some(play);
        self.sequence = Some(sequence);
        Ok(())
    }
}

/// Keep the level from starting what would replace or double the movie's
/// sequence: players of that file, and those of other exclusive sequences.
/// Layered ambience keeps playing.
fn hold_level_players(world: &mut World, path: &str) {
    let players: Vec<(Entity, String)> = world
        .query::<&SequencePlayerComponent>()
        .filter(|(_, p)| p.play_on_start && !p.sequence.is_empty())
        .map(|(entity, p)| (entity, p.sequence.to_string()))
        .collect();
    for (entity, sequence) in players {
        let layered =
            sequence != path && session::read(&sequence).is_ok_and(|s| s.settings.layered);
        if layered {
            continue;
        }
        if let Some(mut player) = world.get_mut::<SequencePlayerComponent>(entity) {
            player.started = true;
        }
    }
}

impl MovieDriver for SequenceDriver {
    fn prepare(&mut self, world: &mut World) -> Result<(), String> {
        let sequence = session::read(&self.input.sequence)
            .map_err(|e| format!("{}: {e}", self.input.sequence))?;
        // A render loses no frames to loading.
        session::load_now(world, &self.input.sequence)?;
        self.start(world, sequence)
    }

    fn length(&self) -> f64 {
        self.sequence.as_ref().map_or(0.0, |s| {
            let rate = s.settings.rate;
            let seconds = s.duration as f64 / TICKS_PER_SECOND as f64;
            if rate > 0.0 {
                seconds / rate
            } else {
                seconds
            }
        })
    }

    fn pose(&mut self, world: &mut World, time: f64) -> Result<Pose, String> {
        let play = self.play.ok_or("the sequence was not prepared")?;
        // No tick has run before the first pose: apply the start of the
        // sequence now. Every later frame is applied by the game's tick.
        if !std::mem::replace(&mut self.started, true) {
            session::apply_now(world);
        }
        let choices = &mut self.choices;
        let (ticks, waiting) = session::with_playback(world, |p| {
            let options = p.director.choices(play);
            if !options.is_empty() {
                let wanted = choices.pop_front();
                let picked = wanted
                    .filter(|wanted| options.contains(wanted))
                    .unwrap_or_else(|| options[0].clone());
                p.director.choose(play, &picked);
            }
            (p.director.time(play), !options.is_empty())
        });
        if waiting {
            session::apply_now(world);
        }
        let ticks = seconds_to_ticks(ticks.unwrap_or(time));
        let camera = self
            .sequence
            .as_ref()
            .and_then(|s| s.shot_at(ticks))
            .map(|shot| shot.camera);
        let cut = self.camera.is_some() && camera != self.camera;
        self.camera = camera;
        Ok(Pose { camera: None, cut })
    }

    fn finish(&mut self, world: &mut World) {
        if let Some(play) = self.play.take() {
            session::with_playback(world, |p| {
                p.director.stop(play);
                p.director.set_eval_mode(pulsar_timeline::EvalMode::Playing);
            });
            session::apply_now(world);
        }
    }
}

#[cfg(test)]
mod tests {
    use engine_backend::scene::{new_scene, SpawnObject};
    use pulsar_scene_model::{SceneWorldExt, Transform};
    use sequencer_format::{Target, TrackData, Value, TRANSFORM};

    use super::*;

    #[test]
    fn the_input_names_a_sequence() {
        assert!(SequenceDriver::create(&serde_json::Value::Null).is_err());
        assert!(SequenceDriver::create(&serde_json::json!({"sequence": ""})).is_err());
        assert!(SequenceDriver::create(&serde_json::json!({"sequence": "a.sequence"})).is_ok());
        assert!(SequenceDriver::create(&serde_json::json!({"sequence": "a", "oops": 1})).is_err());
    }

    #[test]
    fn the_first_frame_is_posed_and_later_ones_follow_the_ticks() {
        let mut scene = new_scene();
        let world = &mut scene.world;
        let cube = world
            .spawn_object(SpawnObject::new("Cube").with_id("cube"))
            .unwrap();
        let mut sequence = Sequence::new("m");
        sequence.duration = 2 * TICKS_PER_SECOND;
        let bound = sequence.add_binding("Cube", Target::Object("cube".into()));
        let track = sequence.add_track(
            bound,
            TrackData::Property {
                component: TRANSFORM.into(),
                property: "position".into(),
                keys: Vec::new(),
            },
        );
        sequence.set_key(track, 0, Value::Vector(vec![1.0, 0.0, 0.0]));
        sequence.set_key(track, sequence.duration, Value::Vector(vec![9.0, 0.0, 0.0]));
        session::with_playback(world, |p| {
            p.cache_asset("m.sequence", std::sync::Arc::new(sequence.clone()))
        });

        let mut driver = SequenceDriver::new(Input {
            sequence: "m.sequence".into(),
            ..Input::default()
        });
        driver.start(world, sequence).unwrap();
        assert_eq!(driver.length(), 2.0);
        let x = |world: &World| world.get::<Transform>(cube).unwrap().load().position[0];
        driver.pose(world, 0.0).unwrap();
        assert_eq!(x(world), 1.0);
        session::advance(world, 1.0);
        driver.pose(world, 1.0).unwrap();
        assert!((x(world) - 5.0).abs() < 1e-6);
    }
}
