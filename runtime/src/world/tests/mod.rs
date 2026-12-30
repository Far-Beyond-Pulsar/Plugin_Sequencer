//! Event tracks against a component made up here. In a `tests` folder, which the
//! plugin gate reads as test code: a registration of a test's own is none of the plugin's.

use engine_class_derive::{engine_class, register_world_component};
use pulsar_scene_model::SpawnObject;
use pulsar_scene_model::attachments::NewInstance;
use pulsar_world_registry::{ComponentPayload, attach_component};

use super::*;

#[engine_class(category = "Test", default, clone, debug, serialize, deserialize)]
pub struct Bell {
    #[property]
    pub rings: i32,
}

#[register_world_component]
impl Bell {}

#[pulsar_scenedb::component_methods]
impl Bell {
    #[reflect_method]
    fn ring(&mut self) {
        self.rings += 1;
    }

    #[world_method]
    fn toll(world: &mut World, entity: Entity) -> Result<(), String> {
        world.get_mut::<Bell>(entity).ok_or("no bell")?.rings += 10;
        Ok(())
    }

    /// Takes an argument, so no event track can call it.
    #[reflect_method]
    fn ring_times(&mut self, times: i32) {
        self.rings += times;
    }

    /// Returns a value, so it is not an event.
    #[reflect_method]
    fn count(&self) -> i32 {
        self.rings
    }
}

#[test]
fn event_tracks_list_and_call_component_methods() {
    let mut world = World::new();
    let object = world
        .spawn_object(SpawnObject::new("Bell").with_id("bell"))
        .unwrap();
    let instance = attach_component(
        &mut world,
        object,
        NewInstance::new("Bell"),
        ComponentPayload::Value(Box::new(Bell::default())),
    )
    .unwrap();

    let names: Vec<_> = event_methods("Bell").map(|m| m.info().name).collect();
    assert_eq!(names, ["ring", "toll"]);

    let mut cache = PropertyCache::default();
    let mut stage = WorldStage {
        world: &mut world,
        cache: &mut cache,
    };
    stage.call("bell", "Bell", "ring").unwrap();
    stage.call("bell", "Bell", "toll").unwrap();
    assert!(stage.call("bell", "Bell", "ring_times").is_err());
    assert_eq!(world.get::<Bell>(instance).unwrap().rings, 11);
}
