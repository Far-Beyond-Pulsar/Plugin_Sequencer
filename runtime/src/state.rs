//! The playing sequences as a component, so a saved game has them: written to
//! an object of its own right before a save ([`keep`]), and read by the first
//! playback of the loaded world ([`resume`]).

use engine_class_derive::{engine_class, world_component};
use pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_scene_model::{SceneWorldExt, SpawnObject};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::{attach_component, ComponentPayload, WorldComponentClass};

use crate::director::{Director, SavedDirector};
use crate::session::Playback;

/// The stable id of the object holding it.
const OBJECT: &str = "sequencer-state";

/// What a saved game knows of the sequences that were playing. The sequencer
/// makes, writes and removes it; no level has one.
#[engine_class(category = "Cinematics", default, clone, debug, serialize, deserialize)]
#[serde(default)]
pub struct SequenceStateComponent {
    pub state: SavedDirector,
}

#[world_component]
impl SequenceStateComponent {}

fn held(world: &World) -> Option<(Entity, SavedDirector)> {
    world
        .query::<&SequenceStateComponent>()
        .next()
        .map(|(instance, c)| (instance, c.state.clone()))
}

/// Make the scene say what plays now (the before-save hook).
pub fn keep(world: &mut World) {
    let saved = world.query::<&Playback>().next().and_then(|(_, playback)| {
        playback.director.save(|bits| {
            let owner = Entity::from_bits(bits);
            world.stable_id_of(owner).map(str::to_owned)
        })
    });
    let held = held(world);
    match (saved, held) {
        (Some(state), Some((instance, before))) => {
            if state != before {
                world.insert(instance, SequenceStateComponent { state });
            }
        }
        (Some(state), None) => add(world, state),
        (None, Some((instance, _))) => {
            if let Some(object) = attachments::owner_of(world, instance) {
                world.despawn_tree(object);
            }
        }
        (None, None) => {}
    }
}

fn add(world: &mut World, state: SavedDirector) {
    let spec = SpawnObject::new("Sequencer state").with_id(OBJECT);
    let object = match world.spawn_object(spec) {
        Ok(object) => object,
        Err(error) => return tracing::error!("playing sequences are not saved: {error}"),
    };
    let class = NewInstance::new(SequenceStateComponent::REGISTRATION.class_name);
    let payload = ComponentPayload::Value(Box::new(SequenceStateComponent { state }));
    if let Err(error) = attach_component(world, object, class, payload) {
        world.despawn_tree(object);
        tracing::error!("playing sequences are not saved: {error}");
    }
}

/// Take up in `director`, new with the session, what a saved game left in
/// `world`.
pub(crate) fn resume(world: &World, director: &mut Director) {
    if let Some((_, state)) = held(world) {
        director.resume(state, |id| world.entity_for(id).map(|e| e.bits()));
    }
}
