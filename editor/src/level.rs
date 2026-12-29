//! The open level: what a sequence can bind and drive, and previewing it
//! without keeping the changes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Weak};

use engine_backend::scene::hierarchy_transform::{parent_matrix, to_matrix};
use engine_backend::scene::SharedScene;
use engine_backend::subsystems::render::EditorCameraState;
use parking_lot::Mutex;
use pulsar_reflection::REGISTRY;
use pulsar_scene_model::{attachments, Name, Parent, SceneWorldExt, Transform};
use pulsar_scenedb::{Entity, World};
use sequencer_format::{
    fade_of, Id, Posed, Sequence, Spawnable, Target, Tick, Value, Values, WorldTrack, TRANSFORM,
};
use sequencer_runtime::director::{PropertyRef, Stage};
use sequencer_runtime::director::SpawnState;
use sequencer_runtime::staging::Staging;
use sequencer_runtime::world::{PropertyCache, WorldStage};
use ui_level_editor::ai_sessions::open_editors;
use ui_level_editor::extend::SharedState;

/// The project path of a level an editor has open.
fn path_of(state: &SharedState) -> Option<String> {
    let open = state.read().scene.current_scene.clone()?;
    Some(relative(open))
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

/// The level `scene` holds now; `None` while an editor's state is busy (an
/// edit hook runs inside its writer's lock, so this may not wait).
fn level_of(scene: &SharedScene) -> Option<Option<String>> {
    for state in open_editors() {
        let held = state.try_read()?;
        if Arc::ptr_eq(&held.scene.shared_scene(), scene) {
            let open = held.scene.current_scene.clone();
            return Some(open.map(relative));
        }
    }
    Some(None)
}

fn relative(open: std::path::PathBuf) -> String {
    let relative = engine_state::get_project_path()
        .and_then(|root| open.strip_prefix(root).ok().map(Path::to_path_buf))
        .unwrap_or(open);
    relative.to_string_lossy().replace('\\', "/")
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
    for held in sequence.values_at(t) {
        if held.binding != binding || held.component != TRANSFORM {
            continue;
        }
        let &[x, y, z] = held.value.channels() else {
            continue;
        };
        match held.property {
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

mod media;
pub mod record;

struct Held {
    scene: SharedScene,
    /// The objects made for spawned bindings, and what each was made from.
    spawned: BTreeMap<String, Spawnable>,
    /// Whether a class one of them needs is still being read.
    loading: bool,
    /// The clips and subtitles of the posed frame.
    media: media::Media,
    /// The level it held when posed; `None` while that is not yet known.
    level: Option<Option<String>>,
    posed: Posed<PropertyRef>,
    cache: PropertyCache,
    /// Whether it wrote a dissolve into the world.
    dissolving: bool,
    /// Whether it wrote a fade into the world.
    fading: bool,
}

/// The level's world as posed values are kept in it.
struct InWorld<'a>(WorldStage<'a>);

impl Values<PropertyRef> for InWorld<'_> {
    fn read(&self, target: &PropertyRef) -> Option<Value> {
        self.0.read(target)
    }

    fn write(&mut self, target: &PropertyRef, value: &Value) -> Result<(), String> {
        self.0.write(target, value)
    }
}

impl Held {
    /// Another level loaded into the scene has values of its own.
    fn follow_level(&mut self) {
        let Some(level) = level_of(&self.scene) else {
            return;
        };
        if self.level.as_ref().is_some_and(|held| *held != level) {
            self.posed.forget();
            self.spawned.clear();
        }
        self.level = Some(level);
    }

    /// Put the level's own values back where `of` accepts.
    fn restore(&mut self, of: impl Fn(&PropertyRef) -> bool) {
        if self.media.is_live() {
            self.media.release(&mut self.scene.write().world);
        }
        if std::mem::take(&mut self.dissolving) {
            sequencer_runtime::dissolve::set(&mut self.scene.write().world, 0.0, 0);
        }
        if std::mem::take(&mut self.fading) {
            sequencer_runtime::staging::set(&mut self.scene.write().world, &Default::default());
        }
        self.follow_level();
        self.give_back(&of);
        let gone: Vec<String> = self
            .spawned
            .keys()
            .filter(|id| {
                of(&PropertyRef {
                    object: (*id).clone(),
                    component: String::new(),
                    property: String::new(),
                })
            })
            .cloned()
            .collect();
        for object in gone {
            self.despawn(&object);
        }
    }

    fn despawn(&mut self, object: &str) {
        self.give_back(&|target: &PropertyRef| target.object == object);
        sequencer_runtime::spawned::despawn(&mut self.scene.write().world, object);
        self.spawned.remove(object);
    }

    /// Make the objects of `wanted`, and remove those no longer in it.
    fn spawn(&mut self, wanted: &BTreeMap<String, (&str, &Spawnable)>) {
        let stale: Vec<String> = self
            .spawned
            .iter()
            .filter(|(id, made)| wanted.get(*id).is_none_or(|(_, spawn)| spawn != made))
            .map(|(id, _)| id.clone())
            .collect();
        for object in stale {
            self.despawn(&object);
        }
        self.loading = false;
        for (id, (name, spawn)) in wanted {
            let state = sequencer_runtime::spawned::spawn(
                &mut self.scene.write().world,
                id,
                name,
                spawn,
            );
            match state {
                SpawnState::Ready => {
                    self.spawned.insert(id.clone(), (*spawn).clone());
                }
                SpawnState::Loading => self.loading = true,
                SpawnState::Failed(error) => {
                    tracing::debug!("sequencer preview: `{name}`: {error}");
                }
            }
        }
    }

    fn give_back(&mut self, of: &impl Fn(&PropertyRef) -> bool) {
        if !self.posed.holds(of) {
            return;
        }
        let mut scene = self.scene.write();
        let mut level = InWorld(WorldStage {
            world: &mut scene.world,
            cache: &mut self.cache,
        });
        for (target, error) in self.posed.give_back(of, &mut level) {
            tracing::warn!("sequencer preview: restoring {target:?}: {error}");
        }
    }
}

/// Every live preview, so a level save can undo them first.
static PREVIEWS: Mutex<Vec<Weak<Mutex<Option<Held>>>>> = Mutex::new(Vec::new());

fn restore_in(scene: &SharedScene, of: impl Fn(&PropertyRef) -> bool) {
    let previews: Vec<_> = PREVIEWS.lock().iter().filter_map(Weak::upgrade).collect();
    for preview in previews {
        if let Some(held) = preview.lock().as_mut() {
            if Arc::ptr_eq(&held.scene, scene) {
                held.restore(&of);
            }
        }
    }
}

/// Put back what previews changed in `scene`: the plugin's level save hook,
/// so a save never writes a previewed pose.
pub fn restore_previews(scene: &SharedScene) {
    restore_in(scene, |_| true);
}

/// The plugin's level edit hook: before the level editor records an edit of
/// `objects` (`None`: any), they hold the level's values again, so undo never
/// records a previewed pose.
pub fn restore_edited(scene: &SharedScene, objects: Option<&[String]>) {
    let objects: Option<BTreeSet<&str>> =
        objects.map(|ids| ids.iter().map(String::as_str).collect());
    restore_in(scene, |target| {
        objects
            .as_ref()
            .is_none_or(|ids| ids.contains(target.object.as_str()))
    });
}

/// A sequence posed in the level. Restores on [`clear`](Self::clear) and on
/// drop. Events are not called and the viewport camera is not taken.
pub struct Preview(Arc<Mutex<Option<Held>>>, u64);

impl Default for Preview {
    fn default() -> Self {
        let held = Arc::new(Mutex::new(None));
        let mut previews = PREVIEWS.lock();
        previews.retain(|p| p.strong_count() > 0);
        previews.push(Arc::downgrade(&held));
        static PREVIEW: AtomicU64 = AtomicU64::new(0);
        Self(held, PREVIEW.fetch_add(1, Ordering::Relaxed))
    }
}

impl Preview {
    /// The stable id of the object this preview makes for a spawned binding.
    pub fn spawn_id(&self, binding: Id) -> String {
        format!("sequence-preview:{}:{binding}", self.1)
    }

    /// Whether a class is still being read, so the pose is not complete.
    pub fn loading(&self) -> bool {
        self.0.lock().as_ref().is_some_and(|held| held.loading)
    }

    /// Pose `scene` as `sequence` (with its sub-sequences copied in) has it
    /// at `t`.
    pub fn apply(&self, scene: &SharedScene, sequence: &Sequence, t: Tick) {
        let mut slot = self.0.lock();
        if slot
            .as_ref()
            .is_some_and(|held| !Arc::ptr_eq(&held.scene, scene))
        {
            if let Some(mut old) = slot.take() {
                old.restore(|_| true);
            }
        }
        let held = slot.get_or_insert_with(|| Held {
            scene: scene.clone(),
            level: level_of(scene),
            media: Default::default(),
            posed: Posed::default(),
            cache: PropertyCache::default(),
            spawned: BTreeMap::new(),
            loading: false,
            dissolving: false,
            fading: false,
        });
        let mut values = BTreeMap::new();
        for set in sequence.values_at(t) {
            let spawned = |binding| self.spawn_id(binding);
            let Some(object) = media::object(sequence, set.binding, &spawned) else {
                continue;
            };
            values.insert(
                PropertyRef {
                    object,
                    component: set.component.to_owned(),
                    property: set.property.to_owned(),
                },
                set.value,
            );
        }
        held.follow_level();
        // Before posing, so their tracks have something to drive.
        let spawned = sequence
            .bindings
            .iter()
            .filter_map(|b| match &b.target {
                Target::Spawned(spawn) => Some((self.spawn_id(b.id), (b.name.as_str(), spawn))),
                _ => None,
            })
            .collect();
        held.spawn(&spawned);
        let mut scene = scene.write();
        // Before the camera moves, so the monitor holds the outgoing view.
        // The top bit keeps the preview's holds apart from a playing game's.
        let dissolve = sequence
            .dissolve_at(t)
            .map(|(shot, weight)| (weight, 1 << 63 | u64::from(shot.id)));
        if dissolve.is_some() || held.dissolving {
            let (weight, hold) = dissolve.unwrap_or_default();
            sequencer_runtime::dissolve::set(&mut scene.world, weight, hold);
            held.dissolving = dissolve.is_some();
        }
        // The fade only: nothing else of the staging reaches an edited level.
        let fade = sequence
            .world_value_at(WorldTrack::Fade, t)
            .and_then(|value| fade_of(&value));
        if fade.is_some() || held.fading {
            sequencer_runtime::staging::set(
                &mut scene.world,
                &Staging {
                    fade,
                    ..Staging::default()
                },
            );
            held.fading = fade.is_some();
        }
        let mut level = InWorld(WorldStage {
            world: &mut scene.world,
            cache: &mut held.cache,
        });
        // Tracks removed or muted since the last pose are given back too.
        for (target, error) in held.posed.pose(values, &mut level) {
            tracing::debug!("sequencer preview: {target:?}: {error}");
        }
    }

    /// Play the clips and subtitles of the frame [`apply`](Self::apply) posed.
    pub fn play_media(
        &self,
        scene: &SharedScene,
        sequence: &Sequence,
        t: Tick,
        playing: bool,
        speed: f64,
    ) {
        if let Some(held) = self.0.lock().as_mut() {
            held.media
                .apply(scene, sequence, t, playing, speed, |binding| self.spawn_id(binding));
        }
    }

    pub fn clear(&self) {
        if let Some(mut held) = self.0.lock().take() {
            held.restore(|_| true);
            // A class edited since is read again next time.
            sequencer_runtime::spawned::forget(&held.scene.read().world);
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
    use sequencer_format::{TrackData, TICKS_PER_SECOND};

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
        // The user moves the previewed cube; the save keeps the move.
        scene
            .write()
            .world
            .get_mut::<Transform>(cube)
            .unwrap()
            .get_mut()
            .position = [3.0, 0.0, 0.0];
        restore_previews(&scene);
        assert_eq!(x(), 3.0);
        preview.apply(&scene, &sequence, 0);
        restore_edited(&scene, Some(&["other".to_owned()]));
        assert_eq!(x(), 7.0, "another object's edit leaves the pose");
        drop(preview);
        assert_eq!(x(), 3.0);
    }
}
