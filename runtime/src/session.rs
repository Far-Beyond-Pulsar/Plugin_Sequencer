//! The session's playback: the director kept in the world, the system that
//! advances it each frame and the calls that reach it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use pulsar_findings::{Category, Finding, Severity};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::SystemContext;
use sequencer_format::Sequence;

use crate::component::{RoleBinding, SequencePlayerComponent};
use crate::director::{Director, Notice, PlayId, PlayOptions, Signal};
use crate::loader::Loader;
use crate::world::{PropertyCache, WorldStage};

const FINDINGS: &str = "sequencer";

/// On an entity of its own, so it lives and dies with the session's world.
#[derive(Default)]
pub struct Playback {
    pub director: Director,
    cache: PropertyCache,
    /// Seconds this session's director has run: the clock players follow.
    pub(crate) clock: f64,
    pub(crate) net: crate::net::Net,
    /// Loaded assets by project path.
    assets: HashMap<String, Arc<Sequence>>,
    loader: Loader,
    /// Files that could not be read, and why; asking again reads them again.
    broken: HashMap<String, String>,
    /// The player components already tried.
    tried: HashSet<Entity>,
    /// The player components whose sequence was asked for ahead of use.
    preloaded: HashSet<Entity>,
    notices: BTreeMap<String, String>,
    /// Signals of an [`apply_now`], published by the next frame's step.
    held: Vec<Signal>,
}

fn holder(world: &mut World) -> Entity {
    let existing = world.query::<&Playback>().next().map(|(e, _)| e);
    existing.unwrap_or_else(|| {
        let entity = world.spawn();
        let mut playback = Playback::default();
        // What a saved game left playing goes on.
        crate::state::resume(world, &mut playback.director);
        world.insert(entity, playback);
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

/// Read the sequence file at `path` in the project or in its `assets` folder,
/// where a packaged game has what a script or another sequence names.
pub fn read(path: &str) -> Result<Sequence, String> {
    let root = engine_state::get_project_path().ok_or("no project is open")?;
    read_in(Path::new(&root), path)
}

fn read_in(root: &Path, path: &str) -> Result<Sequence, String> {
    let mut file = root.join(path);
    if !engine_fs::virtual_fs::is_file(&file) {
        let asset = root.join("assets").join(path);
        if engine_fs::virtual_fs::is_file(&asset) {
            file = asset;
        }
    }
    let bytes = engine_fs::virtual_fs::read_file(&file).map_err(|error| format!("{error:#}"))?;
    Sequence::from_json(&bytes)
}

/// Read `path` and the classes it spawns on this thread, so that a play of it
/// starts at once: for renders, which lose no frames to loading.
pub fn load_now(world: &mut World, path: &str) -> Result<(), String> {
    let loaded = read(path).map_err(|e| format!("{path}: {e}"))?;
    let (sequence, problems) = loaded.flatten(&mut |sub| read(sub));
    for class in sequence.spawned_classes() {
        crate::spawned::load_now(world, class)?;
    }
    with_playback(world, |playback| {
        playback.report(
            problems
                .into_iter()
                .map(|message| Notice {
                    key: format!("sub:{path}:{message}"),
                    message: format!("{path}: sub-sequence {message}"),
                })
                .collect(),
        );
        playback.assets.insert(path.to_owned(), Arc::new(sequence));
    });
    Ok(())
}

impl Playback {
    /// Have `sequence` as the loaded form of `path`.
    #[cfg(test)]
    pub(crate) fn cache_asset(&mut self, path: &str, sequence: Arc<Sequence>) {
        self.assets.insert(path.to_owned(), sequence);
    }

    /// Play the sequence at `path`: now when it is loaded, else once its
    /// file was read off the thread. A file that cannot be read ends the play
    /// with a notice.
    pub fn play(
        &mut self,
        path: &str,
        mut options: PlayOptions,
        caller: &str,
    ) -> Result<PlayId, String> {
        options.source = path.to_owned();
        // What was asked for earlier starts first.
        if !self.director.has_waiting() {
            if let Some(sequence) = self.assets.get(path) {
                return self
                    .director
                    .play(sequence.clone(), options, caller)
                    .map_err(|refused| refused.to_string());
            }
        }
        self.broken.remove(path);
        self.preload(path);
        Ok(self.director.request(options, caller))
    }

    /// Read the sequence at `path` ahead of its first use.
    pub fn preload(&mut self, path: &str) {
        if !path.is_empty() && !self.assets.contains_key(path) && !self.broken.contains_key(path) {
            self.loader.request(path);
        }
    }

    /// Take in the files that arrived, and start the plays that waited for
    /// them once the classes they spawn are read too.
    fn receive(&mut self, world: &World) {
        for (path, loaded) in self.loader.take() {
            match loaded {
                Ok((sequence, problems)) => {
                    self.report(
                        problems
                            .into_iter()
                            .map(|message| Notice {
                                key: format!("sub:{path}:{message}"),
                                message: format!("{path}: sub-sequence {message}"),
                            })
                            .collect(),
                    );
                    self.assets.insert(path, Arc::new(sequence));
                }
                Err(error) => {
                    self.broken.insert(path, error);
                }
            }
        }
        if !self.director.has_waiting() {
            return;
        }
        // Plays a saved game brought back have not asked yet.
        let unread: Vec<String> = self
            .director
            .awaited()
            .filter(|path| !self.assets.contains_key(*path) && !self.broken.contains_key(*path))
            .map(str::to_owned)
            .collect();
        for path in unread {
            self.loader.request(&path);
        }
        let Self {
            director,
            assets,
            broken,
            ..
        } = self;
        director.arrive(|path| match assets.get(path) {
            Some(sequence) => {
                // Every class is asked for, not only the first.
                let loading = sequence.spawned_classes().fold(false, |any, class| {
                    any | crate::spawned::is_loading(world, class)
                });
                (!loading).then(|| Ok(sequence.clone()))
            }
            None => broken.get(path).map(|error| Err(error.clone())),
        });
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
    // Time the sequences dilate runs their own playheads undilated, and the
    // clock players follow with them.
    let delta_seconds = delta_seconds / f64::from(playback.director.dilation());
    playback.clock += delta_seconds;
    crate::net::follow(&mut playback, world);
    playback.receive(world);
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

/// Apply what the director has now, between ticks (the movie driver, whose
/// first frame comes before any tick). What it signals is published by the
/// next step.
pub(crate) fn apply_now(world: &mut World) {
    let signals = advance(world, 0.0);
    with_playback(world, |playback| playback.held.extend(signals));
}

/// The frame's step: start the level's sequences, then advance.
pub fn run(cx: &mut SystemContext<'_>) {
    let world = &mut *cx.world;
    preload_players(world);
    start_players(world);
    let mut signals = with_playback(world, |playback| std::mem::take(&mut playback.held));
    signals.extend(advance(world, f64::from(cx.delta_seconds)));
    crate::events::publish(cx.events, signals);
}

/// Ask for the sequence of every player component new to the session, so a
/// script that plays one later does not wait for the disk.
fn preload_players(world: &mut World) {
    let new: Vec<(Entity, String)> = {
        let playback = world.query::<&Playback>().next();
        world
            .query::<&SequencePlayerComponent>()
            .filter(|(entity, p)| {
                !p.sequence.is_empty()
                    && playback
                        .as_ref()
                        .is_none_or(|(_, held)| !held.preloaded.contains(entity))
            })
            .map(|(entity, p)| (entity, p.sequence.to_string()))
            .collect()
    };
    if new.is_empty() {
        return;
    }
    with_playback(world, |playback| {
        for (entity, path) in new {
            playback.preloaded.insert(entity);
            playback.preload(&path);
        }
    });
}

/// Start the sequence of each `play_on_start` player that has not played yet.
fn start_players(world: &mut World) {
    // A player's machine plays what the server says it plays.
    if !pulsar_class::replication::has_authority(world) {
        return;
    }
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
    fn a_sequence_is_found_in_the_project_and_in_its_assets_folder() {
        use engine_fs::virtual_fs;
        let project = std::env::temp_dir().join(format!("sequence_read_{}", std::process::id()));
        let write = |path: &str, name: &str| {
            let file = project.join(path);
            let json = Sequence::new(name).to_json().unwrap();
            virtual_fs::create_dir_all(file.parent().unwrap()).unwrap();
            virtual_fs::write_file(&file, json.as_bytes()).unwrap();
        };
        write("assets/cinematics/a.sequence", "shipped");
        let name = |path: &str| read_in(&project, path).map(|sequence| sequence.name);
        assert_eq!(name("cinematics/a.sequence").unwrap(), "shipped");
        assert_eq!(name("assets/cinematics/a.sequence").unwrap(), "shipped");
        write("cinematics/a.sequence", "authored");
        assert_eq!(name("cinematics/a.sequence").unwrap(), "authored");
        assert!(name("cinematics/gone.sequence").is_err());
        virtual_fs::delete_path(&project).unwrap();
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
