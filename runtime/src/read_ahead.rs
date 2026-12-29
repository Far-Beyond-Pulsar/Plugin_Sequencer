//! Streaming read-ahead for camera cuts: a shot far from the player would
//! otherwise cut to a level that is still loading.

use glam::DVec3;
use pulsar_scene_model::hierarchy_transform::{parent_matrix, world_matrix_of};
use pulsar_scene_model::{Parent, SceneWorldExt};
use pulsar_scenedb::World;
use sequencer_format::{evaluate, Target, TrackData, Value, TRANSFORM};

use crate::director::Upcoming;
use crate::session::Playback;

/// How far ahead of a cut its camera's surroundings are wanted.
pub const SECONDS: f64 = 5.0;

/// Where `shot`'s camera will be when it starts: its position key then, else
/// where the object is now, else where it will be spawned.
fn position(world: &World, shot: &Upcoming) -> Option<[f64; 3]> {
    let entity = shot.object.as_deref().and_then(|id| world.entity_for(id));
    let keyed = shot.sequence.tracks.iter().find_map(|track| {
        let TrackData::Property {
            component,
            property,
            keys,
        } = &track.data
        else {
            return None;
        };
        let moves = !track.muted
            && track.binding == shot.camera
            && component == TRANSFORM
            && property == "position";
        match moves.then(|| evaluate(keys, shot.at)).flatten()? {
            Value::Vector(v) => match v[..] {
                [x, y, z] => Some(DVec3::new(x, y, z)),
                _ => None,
            },
            _ => None,
        }
    });
    let at = match (keyed, entity) {
        (Some(local), Some(entity)) => {
            let parent = world.get::<Parent>(entity).map(|parent| parent.0);
            parent_matrix(world, parent).transform_point3(local)
        }
        (Some(local), None) => local,
        (None, Some(entity)) => world_matrix_of(world, entity)?.w_axis.truncate(),
        (None, None) => match &shot.sequence.binding(shot.camera)?.target {
            Target::Spawned(spawn) => DVec3::from_array(spawn.position),
            _ => return None,
        },
    };
    Some(at.to_array())
}

/// The places of the cameras about to be cut to.
pub fn camera_positions(world: &World) -> Vec<[f64; 3]> {
    let shots = world
        .query::<&Playback>()
        .next()
        .map(|(_, playback)| playback.director.upcoming_shots(SECONDS))
        .unwrap_or_default();
    shots
        .iter()
        .filter_map(|shot| position(world, shot))
        .collect()
}
