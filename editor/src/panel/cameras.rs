//! The cameras of the sequence, and what the monitors show of them.

use engine_backend::subsystems::render::EditorCameraState;
use gpui::Context;
use sequencer_format::Id;

use super::SequencerEditor;
use crate::level;
use crate::monitor::Wanted;

impl SequencerEditor {
    // ── Cameras ─────────────────────────────────────────────────────────

    /// The bindings that are cameras: they carry one, or a cut shows them.
    pub(super) fn camera_bindings(&self) -> Vec<Id> {
        self.model
            .sequence
            .bindings
            .iter()
            .map(|b| b.id)
            .filter(|id| {
                self.cameras.get(id).copied().unwrap_or(false)
                    || self.model.sequence.shots.iter().any(|s| s.camera == *id)
            })
            .collect()
    }

    /// The camera the program monitor shows.
    pub(super) fn program_camera(&self) -> Option<Id> {
        self.model
            .live_camera()
            .or_else(|| self.camera_bindings().first().copied())
    }

    pub(super) fn poses(
        &mut self,
        scene: &engine_backend::scene::SharedScene,
    ) -> Vec<(Id, EditorCameraState)> {
        // The renderer writes the scene while it draws; try again next tick.
        let Some(scene) = scene.try_read() else {
            return Vec::new();
        };
        self.cameras = self
            .model
            .sequence
            .bindings
            .iter()
            .map(|b| {
                let camera = self
                    .model
                    .object_of(b.id)
                    .is_some_and(|id| level::is_camera(&scene.world, id));
                (b.id, camera)
            })
            .collect();
        let mut cameras = self.camera_bindings();
        cameras.extend(
            self.model
                .live_camera()
                .filter(|live| !cameras.contains(live)),
        );
        cameras
            .into_iter()
            .filter_map(|binding| {
                let object = self.model.object_of(binding)?;
                Some((binding, level::camera_pose(&scene.world, object)?))
            })
            .collect()
    }

    pub(super) fn tick_monitors(&mut self, cx: &mut Context<Self>) {
        // Playback aims the program monitor itself, each frame, and takes no
        // stills: the renderer's time goes to the monitor.
        if !self.show_monitors || self.model.loading {
            return;
        }
        // Also while playing: a level opened then would otherwise leave the
        // monitor without its pipeline until playback stops.
        self.monitors
            .set_pipeline(level::pipeline(self.model.sequence.level.as_deref()));
        if self.model.playing {
            return;
        }
        let Some(scene) = self.model.scene() else {
            // Playing, or no level: the renderers are of a world not ours.
            self.monitors.close();
            return;
        };
        let poses = self.poses(&scene);
        let live = self
            .program_camera()
            .and_then(|live| poses.iter().copied().find(|(id, _)| *id == live));
        if let Some((_, pose)) = live {
            self.monitors.point_program(pose, self.model.version());
        }
        // Three frames a shot: near its start, its middle and near its end.
        let sequence = &self.model.sequence;
        let film: Vec<_> = sequence
            .shots
            .iter()
            .enumerate()
            .flat_map(|(index, shot)| {
                let length = sequence.shot_end(index) - shot.start;
                [1, 3, 5].map(|sixth| (shot.camera, shot.start + length * sixth / 6))
            })
            .collect();
        // A camera's thumbnail stands for the middle of its first shot.
        let cameras: Vec<_> = poses
            .iter()
            .map(|&(id, _)| {
                let first = film.iter().skip(1).step_by(3).find(|(c, _)| *c == id);
                (id, first.map_or(0, |(_, t)| *t))
            })
            .collect();
        let model = &self.model;
        let pose_at = |camera, t| {
            let object = model.object_of(camera)?;
            let scene = scene.read();
            level::camera_pose_at(&scene.world, object, model.shown(), camera, t)
        };
        let wanted = Wanted {
            cameras: &cameras,
            film: &film,
        };
        if self.monitors.tick(&scene, wanted, pose_at) {
            cx.notify();
        }
    }

    /// Where the camera on air is now.
    pub(super) fn aim_program(&mut self) {
        let Some(scene) = self.model.scene() else {
            return;
        };
        let Some(live) = self.program_camera() else {
            return;
        };
        let pose = self
            .model
            .object_of(live)
            .and_then(|object| level::camera_pose(&scene.read().world, object));
        if let Some(pose) = pose {
            self.monitors.point_program(pose, self.model.version());
        }
    }

    pub(super) fn toggle_monitors(&mut self) {
        self.show_monitors ^= true;
        if !self.show_monitors {
            // Off and on again redraws every picture.
            self.monitors.forget();
            self.monitors.close();
        }
    }
}
