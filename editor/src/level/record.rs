//! Keeping level edits for the sequence: the editor side of the level
//! editor's recorder ([`ui_level_editor::extend::EditRecorder`]), and what
//! auto-key and recording read from the level.
//!
//! While armed for some objects, an edit of only those (the gizmo, Details,
//! a tool) is taken: with auto-key the level gets its values back and the new
//! ones wait to be keyed; while recording the object stays where it was
//! dragged, to be sampled, and gets the level's values back when the take
//! ends. Either way the level's undo never holds it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Weak};

use engine_backend::scene::hierarchy_transform::{from_matrix, parent_matrix};
use engine_backend::scene::SharedScene;
use engine_backend::subsystems::render::EditorCameraState;
use parking_lot::Mutex;
use pulsar_scene_model::{Parent, SceneWorldExt, Transform};
use pulsar_scenedb::World;
use sequencer_format::{Value, TRANSFORM};
use sequencer_runtime::director::{PropertyRef, Stage};
use sequencer_runtime::world::{PropertyCache, WorldStage};

use super::{addable, Addable};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    AutoKey,
    Recording,
}

struct Armed {
    owner: u64,
    mode: Mode,
    scene: Weak<<SharedScene as std::ops::Deref>::Target>,
    objects: BTreeSet<String>,
    /// What the edited objects held when the edit began.
    before: BTreeMap<PropertyRef, Value>,
    /// What auto-key took, to be keyed.
    changes: Vec<(PropertyRef, Value)>,
    /// What recording gives back when the take ends.
    originals: BTreeMap<PropertyRef, Value>,
}

impl Armed {
    fn is_for(&self, scene: &SharedScene, ids: &[String]) -> bool {
        std::ptr::eq(self.scene.as_ptr(), Arc::as_ptr(scene))
            && !ids.is_empty()
            && ids.iter().all(|id| self.objects.contains(id))
    }
}

/// One tool records at a time.
static ARMED: Mutex<Option<Armed>> = Mutex::new(None);

/// Take edits of `objects` in `scene` for `owner` from now on.
pub fn arm(owner: u64, mode: Mode, scene: &SharedScene, objects: BTreeSet<String>) {
    let mut armed = ARMED.lock();
    if let Some(held) = armed.as_mut() {
        if held.owner == owner
            && held.mode == mode
            && std::ptr::eq(held.scene.as_ptr(), Arc::as_ptr(scene))
        {
            held.objects = objects;
            return;
        }
    }
    *armed = Some(Armed {
        owner,
        mode,
        scene: Arc::downgrade(scene),
        objects,
        before: BTreeMap::new(),
        changes: Vec::new(),
        originals: BTreeMap::new(),
    });
}

/// Stop taking `owner`'s edits. What recording moved goes back to the level's
/// values.
pub fn disarm(owner: u64) {
    let held = {
        let mut armed = ARMED.lock();
        if armed.as_ref().is_none_or(|a| a.owner != owner) {
            return;
        }
        armed.take()
    };
    if let Some(held) = held {
        if let Some(scene) = held.scene.upgrade() {
            write(&mut scene.write().world, &held.originals);
        }
    }
}

/// What auto-key took since the last call.
pub fn drain(owner: u64) -> Vec<(PropertyRef, Value)> {
    match ARMED.lock().as_mut() {
        Some(armed) if armed.owner == owner => std::mem::take(&mut armed.changes),
        _ => Vec::new(),
    }
}

/// Every property of `ids` a sequence can animate, as the scene holds it.
fn values(world: &mut World, ids: &[String]) -> BTreeMap<PropertyRef, Value> {
    let mut out = BTreeMap::new();
    for id in ids {
        for found in addable(world, id) {
            let Addable::Property {
                component,
                property,
            } = found
            else {
                continue;
            };
            let target = PropertyRef {
                object: id.clone(),
                component,
                property,
            };
            let mut cache = PropertyCache::default();
            let value = WorldStage {
                world,
                cache: &mut cache,
            }
            .read(&target);
            if let Some(value) = value {
                out.insert(target, value);
            }
        }
    }
    out
}

fn write(world: &mut World, values: &BTreeMap<PropertyRef, Value>) {
    let mut cache = PropertyCache::default();
    let mut stage = WorldStage {
        world,
        cache: &mut cache,
    };
    for (target, value) in values {
        if let Err(error) = stage.write(target, value) {
            tracing::warn!("sequencer: {target:?} could not be put back: {error}");
        }
    }
}

/// The recorder's `begin`.
pub fn begin(scene: &SharedScene, ids: &[String]) {
    let mut armed = ARMED.lock();
    let Some(armed) = armed.as_mut().filter(|a| a.is_for(scene, ids)) else {
        return;
    };
    armed.before = values(&mut scene.write().world, ids);
}

/// The recorder's `take`.
pub fn take(scene: &SharedScene, ids: &[String]) -> bool {
    let mut armed = ARMED.lock();
    let Some(armed) = armed.as_mut().filter(|a| a.is_for(scene, ids)) else {
        return false;
    };
    let before = std::mem::take(&mut armed.before);
    let mut scene = scene.write();
    let now = values(&mut scene.world, ids);
    let changed: Vec<(PropertyRef, Value)> = now
        .into_iter()
        .filter(|(target, value)| before.get(target).is_some_and(|held| held != value))
        .collect();
    // Nothing a sequence could hold (a rename, a new component): the level's.
    if changed.is_empty() {
        return false;
    }
    match armed.mode {
        Mode::AutoKey => {
            let back = changed
                .iter()
                .map(|(target, _)| (target.clone(), before[target].clone()))
                .collect();
            write(&mut scene.world, &back);
            armed.changes.extend(changed);
        }
        Mode::Recording => {
            for (target, _) in changed {
                let held = before[&target].clone();
                armed.originals.entry(target).or_insert(held);
            }
        }
    }
    true
}

/// The position, rotation and scale of `object` now.
pub fn transform(scene: &SharedScene, object: &str) -> Option<[[f64; 3]; 3]> {
    let scene = scene.read();
    let entity = scene.world.entity_for(object)?;
    let held = scene.world.get::<Transform>(entity)?.load();
    Some([
        held.position,
        held.rotation.map(f64::from),
        held.scale.map(f64::from),
    ])
}

/// The position and rotation that make a camera object `object` see from
/// `camera`.
pub fn transform_for_camera(
    scene: &SharedScene,
    object: &str,
    camera: &EditorCameraState,
) -> Option<[[f64; 3]; 2]> {
    let scene = scene.read();
    let entity = scene.world.entity_for(object)?;
    let parent = scene.world.get::<Parent>(entity).map(|parent| parent.0);
    Some(local_of(parent_matrix(&scene.world, parent), camera))
}

fn local_of(parent: glam::DMat4, camera: &EditorCameraState) -> [[f64; 3]; 2] {
    let rotation = glam::DQuat::from_rotation_y(-f64::from(camera.yaw))
        * glam::DQuat::from_rotation_x(f64::from(camera.pitch));
    let world =
        glam::DMat4::from_rotation_translation(rotation, glam::DVec3::from_array(camera.position));
    let local = from_matrix(parent.inverse() * world);
    [local.position, local.rotation.map(f64::from)]
}

/// Follows the viewport's camera, a frame behind.
#[derive(Default)]
pub struct CameraWatch {
    asked: Option<Receiver<EditorCameraState>>,
    last: Option<EditorCameraState>,
}

impl CameraWatch {
    /// Where the viewport of `level` looked from, at its last answer.
    pub fn poll(&mut self, level: Option<&str>) -> Option<EditorCameraState> {
        if let Some(answer) = self.asked.as_ref().and_then(|a| a.try_recv().ok()) {
            self.last = Some(answer);
            self.asked = None;
        }
        if self.asked.is_none() {
            if let Some(state) = super::editor(level) {
                let (send, receive) = std::sync::mpsc::channel();
                state.write().build.pending_camera_query = Some(send);
                self.asked = Some(receive);
            }
        }
        self.last
    }
}

/// Where a transform value of a sample goes.
pub fn property(index: usize) -> (&'static str, &'static str) {
    (TRANSFORM, ["position", "rotation", "scale"][index])
}

#[cfg(test)]
mod tests {
    use engine_backend::scene::{new_scene, SpawnObject};

    use super::*;

    fn x(scene: &SharedScene, id: &str) -> f64 {
        transform(scene, id).unwrap()[0][0]
    }

    fn drag(scene: &SharedScene, id: &str, to: f64) {
        let mut held = scene.write();
        let entity = held.world.entity_for(id).unwrap();
        let mut moved = held.world.get_mut::<Transform>(entity).unwrap();
        let mut value = moved.load();
        value.position[0] = to;
        moved.set(value);
    }

    #[test]
    fn auto_key_takes_an_edit_and_gives_the_level_its_value_back() {
        let mut db = new_scene();
        db.world
            .spawn_object(SpawnObject::new("A").with_id("a"))
            .unwrap();
        let scene: SharedScene = Arc::new(parking_lot::RwLock::new(db));
        let ids = vec!["a".to_owned()];
        arm(901, Mode::AutoKey, &scene, ids.iter().cloned().collect());

        begin(&scene, &ids);
        assert!(!take(&scene, &ids), "nothing changed");
        begin(&scene, &ids);
        drag(&scene, "a", 3.0);
        assert!(take(&scene, &ids));
        assert_eq!(x(&scene, "a"), 0.0);
        let changes = drain(901);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].1.channels()[0], 3.0);
        // An object that is not armed is the level's.
        assert!(!take(&scene, &["b".to_owned()]));

        arm(901, Mode::Recording, &scene, ids.iter().cloned().collect());
        begin(&scene, &ids);
        drag(&scene, "a", 5.0);
        assert!(take(&scene, &ids));
        assert_eq!(x(&scene, "a"), 5.0, "it stays, to be sampled");
        disarm(901);
        assert_eq!(x(&scene, "a"), 0.0);
    }

    #[test]
    fn a_camera_s_keys_look_where_the_viewport_did() {
        let camera = EditorCameraState {
            position: [1.0, 2.0, 3.0],
            yaw: 0.5,
            pitch: -0.25,
        };
        let [position, rotation] = local_of(glam::DMat4::IDENTITY, &camera);
        let value = engine_backend::scene::TransformValue {
            position,
            rotation: rotation.map(|r| r as f32),
            scale: [1.0; 3],
        };
        let seen = super::super::pose_of(engine_backend::scene::hierarchy_transform::to_matrix(
            &value,
        ));
        assert!((seen.yaw - 0.5).abs() < 1e-4 && (seen.pitch + 0.25).abs() < 1e-4);
        assert_eq!(seen.position, [1.0, 2.0, 3.0]);
    }
}
