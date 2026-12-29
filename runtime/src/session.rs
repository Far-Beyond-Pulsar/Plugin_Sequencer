//! The session's playback: the director kept in the world, the system that
//! advances it each frame and the calls that reach it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use pulsar_findings::{Category, Finding, Severity};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::SystemContext;
use sequencer_format::Sequence;

use crate::component::{RoleBinding, SequencePlayerComponent};
use crate::director::{Director, Notice, PlayId, PlayOptions, Signal};
use crate::world::{PropertyCache, WorldStage};

const FINDINGS: &str = "sequencer";

/// On an entity of its own, so it lives and dies with the session's world.
#[derive(Default)]
pub struct Playback {
    pub director: Director,
    cache: PropertyCache,
    /// Loaded assets by project path.
    assets: HashMap<String, Arc<Sequence>>,
    /// The player components already tried.
    tried: HashSet<Entity>,
    notices: BTreeMap<String, String>,
}

fn holder(world: &mut World) -> Entity {
    let existing = world.query::<&Playback>().next().map(|(e, _)| e);
    existing.unwrap_or_else(|| {
        let entity = world.spawn();
        world.insert(entity, Playback::default());
        entity
    })
}

/// The session's playback, created on first use.
pub fn with_playback<R>(world: &mut World, f: impl FnOnce(&mut Playback) -> R) -> R {
    let entity = holder(world);
    let mut playback = world
        .get_mut::<Playback>(entity)
        .expect("the holder has the playback");
    f(&mut playback)
}

/// Read the sequence file at project path `path`.
pub fn read(path: &str) -> Result<Sequence, String> {
    let root = engine_state::get_project_path().ok_or("no project is open")?;
    let bytes = engine_fs::virtual_fs::read_file(&PathBuf::from(root).join(path))
        .map_err(|error| format!("{error:#}"))?;
    Sequence::from_json(&bytes)
}

impl Playback {
    /// The sequence at project path `path`, read once a session. A first read
    /// is on the calling thread: sequence files are small.
    fn load(&mut self, path: &str) -> Result<Arc<Sequence>, String> {
        if let Some(found) = self.assets.get(path) {
            return Ok(found.clone());
        }
        let loaded = read(path).map_err(|e| format!("{path}: {e}"))?;
        let (flat, problems) = loaded.flatten(&mut |sub| read(sub));
        self.report(
            problems
                .into_iter()
                .map(|message| Notice {
                    key: format!("sub:{path}:{message}"),
                    message: format!("{path}: sub-sequence {message}"),
                })
                .collect(),
        );
        let sequence = Arc::new(flat);
        self.assets.insert(path.to_owned(), sequence.clone());
        Ok(sequence)
    }

    /// Load and play the sequence at `path`.
    pub fn play(
        &mut self,
        path: &str,
        mut options: PlayOptions,
        caller: &str,
    ) -> Result<PlayId, String> {
        let sequence = self.load(path)?;
        options.source = path.to_owned();
        self.director
            .play(sequence, options, caller)
            .map_err(|refused| refused.to_string())
    }

    fn report(&mut self, notices: Vec<Notice>) {
        let mut changed = false;
        for notice in notices {
            if self.notices.get(&notice.key) != Some(&notice.message) {
                tracing::warn!("sequencer: {}", notice.message);
                self.notices.insert(notice.key, notice.message);
                changed = true;
            }
        }
        if changed {
            let findings = self
                .notices
                .iter()
                .map(|(key, message)| {
                    Finding::new(key, Category::Code, Severity::Warning, message)
                        .subject("Sequencer")
                })
                .collect();
            pulsar_findings::publish(FINDINGS, findings);
        }
    }
}

/// Drop what an earlier session reported.
pub fn level_ended(world: &mut World) {
    let holders: Vec<Entity> = world.query::<&Playback>().map(|(e, _)| e).collect();
    if let Some(&entity) = holders.first() {
        if let Some(mut playback) = world.get_mut::<Playback>(entity) {
            playback.director.stop_all();
        }
        // The level is gone: nothing left to hear how its sequences ended.
        advance(world, 0.0);
    }
    for entity in holders {
        world.despawn(entity);
    }
    pulsar_findings::publish(FINDINGS, Vec::new());
}

/// Advance the director one frame over `world`. Returns what to tell the game.
pub fn advance(world: &mut World, delta_seconds: f64) -> Vec<Signal> {
    let entity = holder(world);
    // Taken out so the director can write the world it lives in.
    let Some(mut playback) = world
        .get_mut::<Playback>(entity)
        .map(|mut p| std::mem::take(&mut *p))
    else {
        return Vec::new();
    };
    let Playback {
        director, cache, ..
    } = &mut playback;
    if !director.is_idle() {
        director.advance(&mut WorldStage { world, cache }, delta_seconds);
    }
    let signals = director.take_signals();
    let notices = director.take_notices();
    playback.report(notices);
    if let Some(mut slot) = world.get_mut::<Playback>(entity) {
        *slot = playback;
    }
    signals
}

/// The frame's step: start the level's sequences, then advance.
pub fn run(cx: &mut SystemContext<'_>) {
    let world = &mut *cx.world;
    start_players(world);
    let signals = advance(world, f64::from(cx.delta_seconds));
    crate::events::publish(cx.events, signals);
}

/// Start the sequence of each `play_on_start` player that has not played yet.
fn start_players(world: &mut World) {
    let players: Vec<(Entity, String, Vec<RoleBinding>)> = world
        .query::<&SequencePlayerComponent>()
        .filter(|(entity, p)| {
            p.play_on_start
                && !p.started
                && !p.sequence.is_empty()
                && pulsar_scene_model::attachments::is_enabled(world, *entity)
        })
        .map(|(entity, p)| (entity, p.sequence.to_string(), p.roles.clone()))
        .collect();
    let started: Vec<Entity> = with_playback(world, |playback| {
        players
            .into_iter()
            .filter(|(entity, path, roles)| {
                // One attempt a session; only a play that began is saved.
                if !playback.tried.insert(*entity) {
                    return false;
                }
                let options = PlayOptions {
                    owner: Some(entity.bits()),
                    bindings: roles
                        .iter()
                        .filter(|r| !r.role.is_empty() && !r.object.is_empty())
                        .map(|r| (r.role.clone(), r.object.clone()))
                        .collect(),
                    ..PlayOptions::default()
                };
                playback
                    .play(path, options, "the level")
                    .inspect_err(|error| tracing::warn!("sequencer: {error}"))
                    .is_ok()
            })
            .map(|(entity, ..)| entity)
            .collect()
    });
    for entity in started {
        if let Some(mut player) = world.get_mut::<SequencePlayerComponent>(entity) {
            player.started = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use engine_backend::scene::{new_scene, SpawnObject};
    use pulsar_scene_model::{SceneWorldExt, Transform, ViewOverride};
    use sequencer_format::{Target, TrackData, Value, TICKS_PER_SECOND, TRANSFORM};

    use super::*;

    #[test]
    fn a_sequence_moves_an_object_holds_the_view_and_gives_both_back() {
        let mut scene = new_scene();
        let world = &mut scene.world;
        let cube = world
            .spawn_object(SpawnObject::new("Cube").with_id("cube"))
            .unwrap();

        let mut sequence = Sequence::new("move");
        sequence.duration = 2 * TICKS_PER_SECOND;
        sequence.settings.restore_at_end = true;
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
        sequence.punch_camera(0, bound);

        with_playback(world, |p| {
            p.director
                .play(Arc::new(sequence), PlayOptions::default(), "test")
                .unwrap()
        });
        let x = |world: &World| world.get::<Transform>(cube).unwrap().load().position[0];
        advance(world, 0.0);
        assert_eq!(x(world), 1.0);
        assert!(world.get::<ViewOverride>(cube).is_some());
        advance(world, 1.0);
        assert!((x(world) - 5.0).abs() < 1e-6);
        advance(world, 5.0);
        assert_eq!(x(world), 0.0, "restored");
        assert!(world.get::<ViewOverride>(cube).is_none());
    }

    #[test]
    fn a_player_that_has_played_stays_played_through_its_saved_form() {
        let fresh = SequencePlayerComponent::default();
        let json = serde_json::to_value(&fresh).unwrap();
        assert!(json.get("started").is_none(), "level files are unchanged");

        let played = SequencePlayerComponent {
            started: true,
            ..fresh
        };
        let json = serde_json::to_value(&played).unwrap();
        let loaded: SequencePlayerComponent = serde_json::from_value(json).unwrap();
        assert!(loaded.started);
    }

    #[test]
    fn a_players_roles_name_objects_and_are_saved_with_it() {
        let player = SequencePlayerComponent {
            roles: vec![RoleBinding {
                role: "Hero".into(),
                object: "Knight".into(),
            }],
            ..Default::default()
        };
        let json = serde_json::to_value(&player).unwrap();
        let loaded: SequencePlayerComponent = serde_json::from_value(json).unwrap();
        assert_eq!(loaded.roles, player.roles);
    }
}
