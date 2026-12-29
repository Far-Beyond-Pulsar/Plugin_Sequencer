//! Spawned objects in the world: class instances marked [`Transient`], so
//! neither a level file nor a saved game keeps them. Their classes are read
//! off the calling thread and held with the world.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pulsar_class::{ClassInstance, ClassRegistry, ClassTemplate};
use pulsar_scene_model::{ObjectType, SceneWorldExt, SpawnObject, TransformValue, Transient};
use pulsar_scenedb::World;
use sequencer_format::Spawnable;

use crate::director::SpawnState;

#[derive(Clone)]
enum Slot {
    Loading,
    Ready(Arc<ClassTemplate>),
    Failed(String),
}

#[derive(Clone, Default)]
struct Held(Arc<Mutex<HashMap<String, Slot>>>);

/// The world's classes for spawning.
#[derive(Default)]
struct Templates(Held);

impl Held {
    fn slots(&self) -> MutexGuard<'_, HashMap<String, Slot>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn load(class: &str) -> Result<Arc<ClassTemplate>, String> {
    let root = PathBuf::from(engine_state::get_project_path().ok_or("no project is open")?);
    let registry = ClassRegistry::scan(&root);
    let entry = registry
        .by_asset(&root, class)
        .or_else(|| registry.by_name(class))
        .ok_or_else(|| format!("`{class}` is not a class of this project"))?;
    Ok(pulsar_class::template(&entry.load_definition()?))
}

/// The class `class` in `held`, asked for if nobody did yet.
fn slot(held: &Held, class: &str) -> Slot {
    if let Some(slot) = held.slots().get(class) {
        return slot.clone();
    }
    held.slots().insert(class.to_owned(), Slot::Loading);
    let done = held.clone();
    let wanted = class.to_owned();
    let finish = move || {
        let slot = load(&wanted).map_or_else(Slot::Failed, Slot::Ready);
        done.slots().insert(wanted, slot);
    };
    let spec = editor_task_queue::ThreadSpec::new(
        "sequence-class-load",
        editor_task_queue::ThreadRole::Io,
    )
    .owner("sequencer_runtime");
    if let Err(error) = editor_task_queue::spawn_thread(spec, finish) {
        let failed = Slot::Failed(format!("no thread to load it: {error}"));
        held.slots().insert(class.to_owned(), failed);
    }
    Slot::Loading
}

/// Ask for `class`; whether it is still on its way.
pub fn is_loading(world: &World, class: &str) -> bool {
    matches!(
        slot(&world.extension::<Templates>().0, class),
        Slot::Loading
    )
}

/// Read `class` on this thread.
pub fn load_now(world: &World, class: &str) -> Result<(), String> {
    let template = load(class)?;
    let held = world.extension::<Templates>();
    held.0
        .slots()
        .insert(class.to_owned(), Slot::Ready(template));
    Ok(())
}

/// Make the object `id` of `spawn`, named `name`, unless it is there.
pub fn spawn(world: &mut World, id: &str, name: &str, spawn: &Spawnable) -> SpawnState {
    if world.entity_for(id).is_some() {
        return SpawnState::Ready;
    }
    match slot(&world.extension::<Templates>().0, &spawn.class) {
        Slot::Loading => SpawnState::Loading,
        Slot::Failed(error) => SpawnState::Failed(error),
        Slot::Ready(template) => instantiate(world, &template, id, name, spawn),
    }
}

fn instantiate(
    world: &mut World,
    template: &Arc<ClassTemplate>,
    id: &str,
    name: &str,
    spawn: &Spawnable,
) -> SpawnState {
    let spec = SpawnObject {
        stable_id: Some(id.to_owned()),
        transform: TransformValue {
            position: spawn.position,
            rotation: spawn.rotation,
            scale: spawn.scale,
        },
        object_type: ObjectType::Blueprint,
        ..SpawnObject::new(name)
    };
    match pulsar_class::world::instantiate_template(world, template, ClassInstance::default(), spec)
    {
        Ok(placement) => {
            if let Some(root) = placement.root {
                let mut objects = world.descendants_of(Some(root));
                objects.push(root);
                for object in objects {
                    world.insert(object, Transient);
                }
            }
            SpawnState::Ready
        }
        Err(error) => SpawnState::Failed(error.to_string()),
    }
}

/// Remove the object `id` and everything under it.
pub fn despawn(world: &mut World, id: &str) {
    if let Some(entity) = world.entity_for(id) {
        world.despawn_tree(entity);
    }
}

/// Forget the classes read, so an edited class is read again.
pub fn forget(world: &World) {
    world.extension::<Templates>().0.slots().clear();
}

#[cfg(test)]
mod tests {
    use engine_backend::scene::new_scene;

    use super::*;

    #[test]
    fn an_unknown_class_fails_and_spawns_nothing() {
        let mut scene = new_scene();
        let wanted = Spawnable::of_class("NoSuchClass");
        let world = &mut scene.world;
        let mut state = spawn(world, "s", "S", &wanted);
        for _ in 0..1000 {
            if state != SpawnState::Loading {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            state = spawn(world, "s", "S", &wanted);
        }
        assert!(matches!(state, SpawnState::Failed(_)), "{state:?}");
        assert!(world.entity_for("s").is_none());
        despawn(world, "s");
    }
}
