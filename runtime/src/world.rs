//! The [`Stage`] over a SceneDB world: properties through reflection,
//! `Transform` directly, the view through [`ViewOverride`].

use std::collections::HashMap;
use std::sync::Arc;

use pulsar_reflection::PropertyMetadata;
use pulsar_scene_model::{Name, SceneWorldExt, Transform, TransformValue, ViewOverride};
use pulsar_scenedb::{ComponentMethod, Entity, World};
use pulsar_script_vm::{call_command_method, command_methods};
use pulsar_world_registry::instances::resolve_instance;
use pulsar_world_registry::{any_to_json, json_to_any, WorldComponentRegistration};
use sequencer_format::{Value, TRANSFORM};

use crate::director::{PropertyRef, SpawnState, Stage};
use crate::staging::Staging;

/// The properties looked up so far, so playback does not rebuild a class's
/// property list every frame.
#[derive(Default)]
pub struct PropertyCache(HashMap<(String, String), Arc<PropertyMetadata>>);

pub struct WorldStage<'a> {
    pub world: &'a mut World,
    pub cache: &'a mut PropertyCache,
}

/// A bound component: the entity holding it and its class.
type Bound = (Entity, &'static WorldComponentRegistration);

/// What an event track can call on a component of `class`.
pub fn event_methods(class: &str) -> impl Iterator<Item = ComponentMethod> {
    pulsar_world_registry::component_id_for_class(class)
        .into_iter()
        .flat_map(command_methods)
}

fn component(world: &World, object: &str, class: &str) -> Result<Bound, String> {
    let entity = world.entity_for(object).ok_or("the object is gone")?;
    let registration = pulsar_world_registry::world_component(class)
        .ok_or_else(|| format!("`{class}` is not a component class"))?;
    let instance = resolve_instance(world, entity, class, 0)
        .ok_or_else(|| format!("the object has no {class}"))?;
    Ok((instance, registration))
}

impl PropertyCache {
    fn get(
        &mut self,
        world: &World,
        (instance, registration): Bound,
        property: &str,
    ) -> Result<Arc<PropertyMetadata>, String> {
        let key = (registration.class_name.to_owned(), property.to_owned());
        if let Some(found) = self.0.get(&key) {
            return Ok(found.clone());
        }
        let class = (registration.get_as_engine_class)(world, instance)
            .ok_or("the component has no value")?;
        let found = class
            .get_properties()
            .into_iter()
            .find(|p| p.name == property)
            .ok_or_else(|| format!("{} has no `{property}`", registration.class_name))?;
        let found = Arc::new(found);
        self.0.insert(key, found.clone());
        Ok(found)
    }
}

/// Integral numbers as JSON integers, so integer properties accept them.
fn json(value: &Value) -> serde_json::Value {
    match value {
        Value::Number(n) if n.fract() == 0.0 && n.abs() < 9e15 => {
            serde_json::json!(*n as i64)
        }
        other => other.to_json(),
    }
}

fn transform_field(transform: &TransformValue, property: &str) -> Option<[f64; 3]> {
    match property {
        "position" => Some(transform.position),
        "rotation" => Some(transform.rotation.map(f64::from)),
        "scale" => Some(transform.scale.map(f64::from)),
        _ => None,
    }
}

impl Stage for WorldStage<'_> {
    fn resolve(&self, object: &str) -> Option<String> {
        if self.world.entity_for(object).is_some() {
            return Some(object.to_owned());
        }
        let (entity, _) = self
            .world
            .query::<&Name>()
            .find(|(_, name)| name.0 == object)?;
        self.world.stable_id_of(entity).map(str::to_owned)
    }

    fn read(&self, target: &PropertyRef) -> Option<Value> {
        if target.component == TRANSFORM {
            let entity = self.world.entity_for(&target.object)?;
            let transform = self.world.get::<Transform>(entity)?.load();
            return transform_field(&transform, &target.property).map(|v| Value::Vector(v.into()));
        }
        let (instance, registration) =
            component(self.world, &target.object, &target.component).ok()?;
        let class = (registration.get_as_engine_class)(self.world, instance)?;
        let property = class
            .get_properties()
            .into_iter()
            .find(|p| p.name == target.property)?;
        let value = (property.getter)(class);
        Value::from_json(&any_to_json(&target.property, value.as_ref()).ok()?)
    }

    fn write(&mut self, target: &PropertyRef, value: &Value) -> Result<(), String> {
        if target.component == TRANSFORM {
            let entity = self
                .world
                .entity_for(&target.object)
                .ok_or("the object is gone")?;
            let before = self
                .world
                .get::<Transform>(entity)
                .ok_or("the object has no transform")?
                .load();
            let mut next = before;
            let &[x, y, z] = value.channels() else {
                return Err("a transform value has three numbers".into());
            };
            match target.property.as_str() {
                "position" => next.position = [x, y, z],
                "rotation" => next.rotation = [x as f32, y as f32, z as f32],
                "scale" => next.scale = [x as f32, y as f32, z as f32],
                other => return Err(format!("a transform has no `{other}`")),
            }
            // An unchanged write would still re-upload the row.
            if before != next {
                if let Some(mut transform) = self.world.get_mut::<Transform>(entity) {
                    transform.set(next);
                }
            }
            return Ok(());
        }
        let bound = component(self.world, &target.object, &target.component)?;
        let property = self.cache.get(self.world, bound, &target.property)?;
        let (instance, registration) = bound;
        let class = (registration.get_as_engine_class)(self.world, instance)
            .ok_or("the component has no value")?;
        let current = (property.getter)(class);
        let current = any_to_json(property.name, current.as_ref()).map_err(|e| e.to_string())?;
        if Value::from_json(&current).as_ref() == Some(value) {
            return Ok(());
        }
        let typed = json_to_any(property.name, property.type_info, json(value))
            .or_else(|error| match value {
                // A blended value on an integer property.
                Value::Number(n) => json_to_any(
                    property.name,
                    property.type_info,
                    json(&Value::Number(n.round())),
                ),
                _ => Err(error),
            })
            .map_err(|e| e.to_string())?;
        let mut guard = (registration.get_as_engine_class_mut)(self.world, instance)
            .ok_or("the component has no value")?;
        (property.setter)(&mut *guard, typed);
        (registration.property_written)(&mut *guard, Some(property.name));
        Ok(())
    }

    fn call(&mut self, object: &str, class: &str, method: &str) -> Result<(), String> {
        let (instance, registration) = component(self.world, object, class)?;
        call_command_method(
            self.world,
            instance,
            (registration.component_type)(),
            method,
        )
    }

    fn set_view_weight(&mut self, weight: f32) {
        let held: Vec<Entity> = self
            .world
            .query::<&ViewOverride>()
            .map(|(entity, _)| entity)
            .collect();
        for entity in held {
            self.world.insert(entity, ViewOverride { weight });
        }
    }

    fn preload(&mut self, sequence: &sequencer_format::Sequence) {
        crate::clip_stage::preload(sequence);
    }

    fn evaluate_clips(
        &mut self,
        driver: &str,
        calls: &[crate::director::ClipCall],
        mode: pulsar_timeline::EvalMode,
    ) -> Result<(), String> {
        crate::clip_stage::evaluate(self.world, driver, calls, mode)
    }

    fn release_clips(
        &mut self,
        driver: &str,
        keys: &[(crate::director::PlayId, sequencer_format::Id)],
    ) {
        crate::clip_stage::release(self.world, driver, keys);
    }

    fn subtitle(
        &mut self,
        key: (crate::director::PlayId, sequencer_format::Id),
        line: Option<&sequencer_format::SubtitleClip>,
    ) {
        crate::clip_stage::subtitle(self.world, key, line);
    }

    fn set_staging(&mut self, staging: &Staging) {
        crate::staging::set(self.world, staging);
    }

    fn set_dissolve(&mut self, weight: f32, hold: u64) {
        crate::dissolve::set(self.world, weight, hold);
    }

    fn spawn(
        &mut self,
        object: &str,
        name: &str,
        spawn: &sequencer_format::Spawnable,
    ) -> SpawnState {
        crate::spawned::spawn(self.world, object, name, spawn)
    }

    fn despawn(&mut self, object: &str) {
        crate::spawned::despawn(self.world, object);
    }

    fn set_view(&mut self, object: Option<&str>) {
        let held: Vec<Entity> = self
            .world
            .query::<&ViewOverride>()
            .map(|(entity, _)| entity)
            .collect();
        for entity in held {
            self.world.remove::<ViewOverride>(entity);
        }
        if let Some(entity) = object.and_then(|id| self.world.entity_for(id)) {
            self.world.insert(entity, ViewOverride::default());
        }
    }
}

#[cfg(test)]
mod tests {
    use engine_class_derive::{engine_class, register_world_component};
    use pulsar_scene_model::attachments::NewInstance;
    use pulsar_scene_model::SpawnObject;
    use pulsar_world_registry::{attach_component, ComponentPayload};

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
}
