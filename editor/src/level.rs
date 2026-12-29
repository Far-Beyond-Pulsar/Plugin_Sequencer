//! The open level: what a sequence can bind and drive, and previewing it
//! without keeping the changes.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Weak};

use engine_backend::scene::hierarchy_transform::{parent_matrix, to_matrix};
use engine_backend::scene::SharedScene;
use engine_backend::subsystems::render::EditorCameraState;
use parking_lot::Mutex;
use pulsar_reflection::REGISTRY;
use pulsar_scene_model::{attachments, Name, Parent, SceneWorldExt, Transform};
use pulsar_scenedb::{Entity, World};
use sequencer_format::{evaluate, Id, Sequence, Target, Tick, TrackData, Value, TRANSFORM};
use sequencer_runtime::director::{PropertyRef, Stage};
use sequencer_runtime::world::{PropertyCache, WorldStage};
use ui_level_editor::ai_sessions::open_editors;
use ui_level_editor::extend::SharedState;

/// The project path of a level an editor has open.
fn path_of(state: &SharedState) -> Option<String> {
    let open = state.read().scene.current_scene.clone()?;
    let relative = engine_state::get_project_path()
        .and_then(|root| open.strip_prefix(root).ok().map(Path::to_path_buf))
        .unwrap_or(open);
    Some(relative.to_string_lossy().replace('\\', "/"))
}

/// The open level editor showing `wanted`, or any when `None`.
fn editor(wanted: Option<&str>) -> Option<SharedState> {
    open_editors()
        .into_iter()
        .find(|state| wanted.is_none_or(|w| path_of(state).is_some_and(|p| same_level(&p, w))))
}

fn same_level(a: &str, b: &str) -> bool {
    a.replace('\\', "/")
        .eq_ignore_ascii_case(&b.replace('\\', "/"))
}

/// The level open in the level editor.
pub fn open_path() -> Option<String> {
    path_of(&editor(None)?)
}

/// The level `scene` holds now.
fn level_of(scene: &SharedScene) -> Option<String> {
    open_editors()
        .into_iter()
        .find(|state| Arc::ptr_eq(&state.read().scene.shared_scene(), scene))
        .and_then(|state| path_of(&state))
}

/// The scene of the level `wanted` (any when `None`) while it is open and
/// being edited: during Play the world is the game's, and nothing here
/// touches it.
pub fn scene(wanted: Option<&str>) -> Option<SharedScene> {
    let state = editor(wanted)?;
    let state = state.read();
    state
        .scene
        .is_edit_mode()
        .then(|| state.scene.shared_scene())
}

/// The pose a camera on `object` gives the viewport: its eye and where it
/// looks (the viewport camera has no roll).
pub fn camera_pose(world: &World, object: &str) -> Option<EditorCameraState> {
    let entity = world.entity_for(object)?;
    let matrix = engine_backend::scene::hierarchy_transform::world_matrix_of(world, entity)?;
    Some(pose_of(matrix))
}

/// The render pipeline the level `wanted` draws with (its World Settings).
/// Every renderer of that level's cameras takes it: the sequencer has none
/// of its own.
pub fn pipeline(wanted: Option<&str>) -> Option<String> {
    editor(wanted)?
        .read()
        .scene
        .world_settings
        .render_pipeline
        .clone()
}

/// The pose the camera a binding names has at `t`, from the sequence's
/// transform keys over where the level has it. Nothing is written, so a frame
/// can be drawn for any time without moving the level.
pub fn camera_pose_at(
    world: &World,
    object: &str,
    sequence: &Sequence,
    binding: Id,
    t: Tick,
) -> Option<EditorCameraState> {
    let entity = world.entity_for(object)?;
    let mut local = world.get::<Transform>(entity)?.load();
    for track in &sequence.tracks {
        if track.binding != binding || track.muted || !track.active_at(t) {
            continue;
        }
        let TrackData::Property {
            component,
            property,
            keys,
        } = &track.data
        else {
            continue;
        };
        if component != TRANSFORM {
            continue;
        }
        let Some(value) = evaluate(keys, t) else {
            continue;
        };
        let &[x, y, z] = value.channels() else {
            continue;
        };
        match property.as_str() {
            "position" => local.position = [x, y, z],
            "rotation" => local.rotation = [x as f32, y as f32, z as f32],
            _ => {}
        }
    }
    let parent = world.get::<Parent>(entity).map(|parent| parent.0);
    Some(pose_of(parent_matrix(world, parent) * to_matrix(&local)))
}

fn pose_of(matrix: glam::DMat4) -> EditorCameraState {
    let (_, rotation, position) = matrix.to_scale_rotation_translation();
    let forward = rotation.as_quat() * glam::Vec3::NEG_Z;
    EditorCameraState {
        position: position.to_array(),
        yaw: forward.x.atan2(-forward.z),
        pitch: forward.y.clamp(-1.0, 1.0).asin(),
    }
}

/// The viewport taken over to look through the sequence's cameras, and given
/// back where it was.
#[derive(Default)]
pub struct ViewportLook {
    before: Option<EditorCameraState>,
    asked: Option<Receiver<EditorCameraState>>,
}

impl ViewportLook {
    /// Point the viewport at `camera`. The pose it had is asked for first.
    pub fn look(&mut self, level: Option<&str>, camera: EditorCameraState) {
        let Some(state) = editor(level) else {
            return;
        };
        if let Some(pose) = self.asked.as_ref().and_then(|a| a.try_recv().ok()) {
            self.before = Some(pose);
            self.asked = None;
        }
        let mut state = state.write();
        if self.before.is_none() {
            // Wait for the answer before moving the camera.
            if self.asked.is_none() {
                let (send, receive) = std::sync::mpsc::channel();
                state.build.pending_camera_query = Some(send);
                self.asked = Some(receive);
            }
            return;
        }
        state.build.pending_camera = Some(camera);
    }

    /// Whether it is still waiting to learn where the viewport was.
    pub fn waiting(&self) -> bool {
        self.asked.is_some()
    }

    pub fn give_back(&mut self) {
        self.asked = None;
        if let (Some(before), Some(state)) = (self.before.take(), editor(None)) {
            state.write().build.pending_camera = Some(before);
        }
    }
}

impl Drop for ViewportLook {
    fn drop(&mut self) {
        self.give_back();
    }
}

/// An object of the level.
#[derive(Clone, Debug)]
pub struct LevelObject {
    pub id: String,
    pub name: String,
}

fn describe(world: &World, entity: Entity) -> Option<LevelObject> {
    let id = world.stable_id_of(entity)?.to_owned();
    let name = world
        .get::<Name>(entity)
        .map_or_else(|| id.clone(), |n| n.0.clone());
    Some(LevelObject { id, name })
}

/// The object selected in the level editor.
pub fn selected(world: &World) -> Option<LevelObject> {
    describe(world, world.selected_entity()?)
}

/// Every object of the level by name, and whether it is a camera.
pub fn objects(world: &World) -> Vec<(LevelObject, bool)> {
    let mut all: Vec<(LevelObject, bool)> = world
        .query::<&Name>()
        .filter_map(|(entity, _)| {
            let object = describe(world, entity)?;
            let camera = is_camera(world, &object.id);
            Some((object, camera))
        })
        .collect();
    all.sort_by_key(|(object, _)| object.name.to_lowercase());
    all
}

pub fn exists(world: &World, id: &str) -> bool {
    world.entity_for(id).is_some()
}

/// Whether the object carries a camera component.
pub fn is_camera(world: &World, id: &str) -> bool {
    let Some(entity) = world.entity_for(id) else {
        return false;
    };
    attachments::instances(world, entity)
        .into_iter()
        .filter_map(|i| attachments::meta(world, i))
        .any(|meta| meta.class_name.contains("Camera"))
}

/// Something of an object a track can drive or call.
#[derive(Clone, Debug, PartialEq)]
pub enum Addable {
    Property { component: String, property: String },
    Event { component: String, method: String },
}

impl Addable {
    pub fn label(&self) -> String {
        match self {
            Self::Property {
                component,
                property,
            } => format!("{component} · {property}"),
            Self::Event { component, method } => format!("Event · {component}::{method}"),
        }
    }
}

/// Everything of object `id` a sequence can animate or call.
pub fn addable(world: &mut World, id: &str) -> Vec<Addable> {
    let Some(entity) = world.entity_for(id) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if world.get::<Transform>(entity).is_some() {
        out.extend(
            ["position", "rotation", "scale"].map(|property| Addable::Property {
                component: TRANSFORM.into(),
                property: property.into(),
            }),
        );
    }
    let mut classes: Vec<String> = attachments::instances(world, entity)
        .into_iter()
        .filter_map(|i| attachments::meta(world, i).map(|m| m.class_name.clone()))
        .collect();
    classes.sort();
    classes.dedup();
    for class in classes {
        let Some(registration) = pulsar_world_registry::world_component(&class) else {
            continue;
        };
        let Some(instance) =
            pulsar_world_registry::instances::resolve_instance(world, entity, &class, 0)
        else {
            continue;
        };
        let Some(value) = (registration.get_as_engine_class)(world, instance) else {
            continue;
        };
        let names: Vec<&str> = value.get_properties().iter().map(|p| p.name).collect();
        let mut cache = PropertyCache::default();
        let stage = WorldStage {
            world: &mut *world,
            cache: &mut cache,
        };
        for property in names {
            let target = PropertyRef {
                object: id.to_owned(),
                component: class.clone(),
                property: property.to_owned(),
            };
            // Only what a key can hold.
            if stage.read(&target).is_some() {
                out.push(Addable::Property {
                    component: class.clone(),
                    property: property.to_owned(),
                });
            }
        }
        for method in REGISTRY.get_methods(&class).unwrap_or_default() {
            if method.params.is_empty() && method.return_type.is_none() {
                out.push(Addable::Event {
                    component: class.clone(),
                    method: method.name.to_owned(),
                });
            }
        }
    }
    out
}

/// The property's value in the level now.
pub fn read(world: &mut World, target: &PropertyRef) -> Option<Value> {
    let mut cache = PropertyCache::default();
    WorldStage {
        world,
        cache: &mut cache,
    }
    .read(target)
}

struct Held {
    scene: SharedScene,
    /// The level it held when posed.
    level: Option<String>,
    /// What each previewed property held in the level.
    originals: BTreeMap<PropertyRef, Value>,
    cache: PropertyCache,
}

impl Held {
    /// Put the level's own values back, those `keep` accepts excepted.
    fn restore(&mut self, keep: impl Fn(&PropertyRef) -> bool) {
        // Another level was loaded into the scene: its values are its own.
        if level_of(&self.scene) != self.level {
            self.originals.clear();
        }
        if self.originals.keys().all(&keep) {
            return;
        }
        let scene = self.scene.clone();
        let mut scene = scene.write();
        let mut stage = WorldStage {
            world: &mut scene.world,
            cache: &mut self.cache,
        };
        self.originals.retain(|target, value| {
            if keep(target) {
                return true;
            }
            if let Err(error) = stage.write(target, value) {
                tracing::warn!("sequencer preview: restoring {target:?}: {error}");
            }
            false
        });
    }
}

/// Every live preview, so a level save can undo them first.
static PREVIEWS: Mutex<Vec<Weak<Mutex<Option<Held>>>>> = Mutex::new(Vec::new());

/// Put back what previews changed in `scene`: the plugin's level save hook,
/// so a save never writes a previewed pose.
pub fn restore_previews(scene: &SharedScene) {
    let previews: Vec<_> = PREVIEWS.lock().iter().filter_map(Weak::upgrade).collect();
    for preview in previews {
        if let Some(held) = preview.lock().as_mut() {
            if Arc::ptr_eq(&held.scene, scene) {
                held.restore(|_| false);
            }
        }
    }
}

/// A sequence posed in the level. Restores on [`clear`](Self::clear) and on
/// drop. Events are not called and the viewport camera is not taken.
pub struct Preview(Arc<Mutex<Option<Held>>>);

impl Default for Preview {
    fn default() -> Self {
        let held = Arc::new(Mutex::new(None));
        let mut previews = PREVIEWS.lock();
        previews.retain(|p| p.strong_count() > 0);
        previews.push(Arc::downgrade(&held));
        Self(held)
    }
}

impl Preview {
    /// Pose `scene` as `sequence` has it at `t`.
    pub fn apply(&self, scene: &SharedScene, sequence: &Sequence, t: Tick) {
        let mut slot = self.0.lock();
        if slot
            .as_ref()
            .is_some_and(|held| !Arc::ptr_eq(&held.scene, scene))
        {
            if let Some(mut old) = slot.take() {
                old.restore(|_| false);
            }
        }
        let held = slot.get_or_insert_with(|| Held {
            scene: scene.clone(),
            level: level_of(scene),
            originals: BTreeMap::new(),
            cache: PropertyCache::default(),
        });
        let mut values = BTreeMap::new();
        for track in sequence
            .tracks
            .iter()
            .filter(|x| !x.muted && x.active_at(t))
        {
            let TrackData::Property {
                component,
                property,
                keys,
            } = &track.data
            else {
                continue;
            };
            let object = sequence
                .binding(track.binding)
                .and_then(|b| match &b.target {
                    Target::Object(id) => Some(id.clone()),
                    Target::Role { default } => default.clone(),
                });
            let (Some(object), Some(value)) = (object, evaluate(keys, t)) else {
                continue;
            };
            values.insert(
                PropertyRef {
                    object,
                    component: component.clone(),
                    property: property.clone(),
                },
                value,
            );
        }
        let level = level_of(scene);
        if held.level != level {
            held.originals.clear();
            held.level = level;
        }
        // Tracks removed or muted since the last pose.
        held.restore(|target| values.contains_key(target));
        let mut scene = scene.write();
        let mut stage = WorldStage {
            world: &mut scene.world,
            cache: &mut held.cache,
        };
        for (target, value) in values {
            if !held.originals.contains_key(&target) {
                let Some(original) = stage.read(&target) else {
                    continue;
                };
                held.originals.insert(target.clone(), original);
            }
            if let Err(error) = stage.write(&target, &value) {
                tracing::debug!("sequencer preview: {target:?}: {error}");
            }
        }
    }

    pub fn clear(&self) {
        if let Some(mut held) = self.0.lock().take() {
            held.restore(|_| false);
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use engine_backend::scene::{new_scene, SpawnObject};
    use sequencer_format::TICKS_PER_SECOND;

    use super::*;

    #[test]
    fn a_preview_poses_the_level_and_a_save_sees_the_level_s_own_values() {
        let scene: SharedScene = Arc::new(parking_lot::RwLock::new(new_scene()));
        let cube = scene
            .write()
            .world
            .spawn_object(SpawnObject::new("Cube").with_id("cube"))
            .unwrap();
        let mut sequence = Sequence::new("s");
        let bound = sequence.add_binding("Cube", Target::Object("cube".into()));
        let track = sequence.add_track(
            bound,
            TrackData::Property {
                component: TRANSFORM.into(),
                property: "position".into(),
                keys: Vec::new(),
            },
        );
        sequence.set_key(track, TICKS_PER_SECOND, Value::Vector(vec![7.0, 0.0, 0.0]));
        let x = || {
            scene
                .read()
                .world
                .get::<Transform>(cube)
                .unwrap()
                .load()
                .position[0]
        };

        let preview = Preview::default();
        preview.apply(&scene, &sequence, 0);
        assert_eq!(x(), 7.0);
        restore_previews(&scene);
        assert_eq!(x(), 0.0);
        preview.apply(&scene, &sequence, 0);
        drop(preview);
        assert_eq!(x(), 0.0);
    }
}
