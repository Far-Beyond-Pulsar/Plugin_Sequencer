//! The sequencer editor: its state and what the user does to it. The views
//! are in `chrome` (toolbar, monitors, details, status), `side` (the track
//! list) and `timeline` (the painted lanes).

mod chrome;
mod objects;
mod side;
mod timeline;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use editor_task_queue::{TaskDescription, TaskDuration};
use engine_backend::subsystems::render::EditorCameraState;
use gpui::prelude::*;
use gpui::*;
use sequencer_format::{
    evaluate, EventKey, Id, Sequence, Tick, TrackData, Value, TICKS_PER_SECOND,
};
use sequencer_runtime::director::PropertyRef;
use ui::dock::{Panel, PanelEvent};
use ui::input::InputState;
use ui::PixelsExt as _;
use ui::{h_flex, v_flex, ActiveTheme};
use ui_common::in_task::InTask as _;
use ui_common::{AssetPickedEvent, AssetPicker, AssetQuery};
use ui_core::actions::OpenFile;
use ui_gpu_canvas::GpuCanvas;

use crate::layout::{self, Hit, Rows, View, HEAD_HEIGHT, NAV_HEIGHT};
use crate::level::{self, Addable};
use crate::model::{self, Model, Nested};
use crate::monitor::{Monitors, Wanted};

/// A drag in progress. Edits restart from `before` on every move, so keys
/// passed over are not replaced.
enum Drag {
    Scrub,
    Keys {
        grabbed: Tick,
        before: Box<Sequence>,
        /// In a curve lane: the channel, where it was grabbed and the value a
        /// pixel is worth.
        value: Option<(usize, f32, f64)>,
    },
    /// Scrubbing a property's value beside its name.
    Value {
        track: Id,
        channel: usize,
        x: f32,
        from: Value,
        per_pixel: f64,
    },
    Cut {
        index: usize,
    },
    Box {
        from: (f32, f32),
        to: (f32, f32),
    },
    /// Panning with the overview strip.
    Overview,
}

pub struct SequencerEditor {
    /// Reading the file; dropped with the editor.
    _load: Task<()>,
    /// Read the sub-sequence files again: they may have been saved since.
    stale_nested: bool,
    _reload: Option<Task<()>>,
    /// Advances the camera stills.
    _monitor_clock: Task<()>,
    model: Model,
    view: Option<View>,
    scroll: f32,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The GPU surface the lanes are drawn into.
    canvas: Rc<RefCell<GpuCanvas>>,
    drag: Option<Drag>,
    rows: Rows,
    monitors: Monitors,
    show_monitors: bool,
    /// Whether monitor frames are being presented (`present_frames`).
    presenting: bool,
    /// When the panel was last laid out, and the camera on air then.
    ui_drawn: (Instant, Option<Id>),
    /// Which bindings' objects carry a camera, as of the last look.
    cameras: HashMap<Id, bool>,
    search: Option<(Entity<InputState>, Subscription)>,
    object_menu: Option<objects::ObjectMenu>,
    /// The level list, while it is open.
    picker: Option<(Entity<AssetPicker>, Subscription)>,
    last_frame: Option<Instant>,
    focus_handle: FocusHandle,
}

/// The refresh of the window's display in millihertz (0: unknown).
fn refresh_millihertz(window: &Window, cx: &App) -> u32 {
    window
        .display(cx)
        .or_else(|| cx.primary_display())
        .and_then(|display| display.refresh_rate_millihertz())
        .unwrap_or(0)
}

/// One colour a binding, by its position.
fn binding_color(sequence: &Sequence, binding: Id) -> Hsla {
    const PALETTE: [u32; 8] = [
        0x4f9de8, 0xe8954f, 0xc46be0, 0x4cc38a, 0xd0a13c, 0xe8c84f, 0x58c4d0, 0x5fbf6a,
    ];
    let index = sequence
        .bindings
        .iter()
        .position(|b| b.id == binding)
        .unwrap_or(0);
    rgb(PALETTE[index % PALETTE.len()]).into()
}

/// How often playback lays the panel out again, between cuts.
const UI_WHILE_PLAYING: Duration = Duration::from_millis(250);

fn task(title: &str) -> TaskDescription {
    TaskDescription::new(title, "sequencer", TaskDuration::Short)
}

impl SequencerEditor {
    pub fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let read = path.clone();
        let load = cx.in_task(
            task("Open sequence"),
            move |_| {
                let bytes = engine_fs::virtual_fs::read_file(&read).unwrap_or_default();
                let nested = Sequence::from_json(&bytes)
                    .map(|sequence| model::read_nested(&sequence, sequencer_runtime::session::read))
                    .unwrap_or_default();
                (bytes, nested)
            },
            |editor: &mut Self, (bytes, nested): (Vec<u8>, Nested), cx| {
                editor.model.loaded(&bytes, nested);
                // Fit the view to the length just read.
                editor.view = None;
                cx.notify();
            },
        );
        let clock = cx.spawn(async move |editor, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(40))
                .await;
            if editor
                .update(cx, |editor, cx| editor.tick_monitors(cx))
                .is_err()
            {
                break;
            }
        });
        Self {
            _load: load,
            stale_nested: false,
            _reload: None,
            _monitor_clock: clock,
            model: Model::opening(path),
            view: None,
            scroll: 0.0,
            bounds: Rc::new(Cell::new(Bounds::default())),
            canvas: Rc::default(),
            drag: None,
            rows: Rows::default(),
            monitors: Monitors::default(),
            show_monitors: true,
            presenting: false,
            ui_drawn: (Instant::now(), None),
            cameras: HashMap::new(),
            search: None,
            picker: None,
            object_menu: None,
            last_frame: None,
            focus_handle: cx.focus_handle(),
        }
    }

    /// Read the sub-sequence files again, off the UI thread.
    fn reload_nested(&mut self, cx: &mut Context<Self>) {
        if self.model.loading || self.model.sequence.subsequences.is_empty() {
            return;
        }
        let sequence = self.model.sequence.clone();
        self._reload = Some(cx.in_task(
            task("Read sub-sequences"),
            move |_| model::read_nested(&sequence, sequencer_runtime::session::read),
            |editor: &mut Self, nested, cx| {
                editor.model.set_nested(nested);
                cx.notify();
            },
        ));
    }

    /// Write the sequence, off the UI thread.
    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(json) = self.model.start_save() else {
            return;
        };
        let path = self.model.path.clone();
        cx.in_task(
            task("Save sequence"),
            move |_| {
                engine_fs::virtual_fs::write_file(&path, json.as_bytes())
                    .map_err(|e| format!("{e:#}"))
            },
            |editor: &mut Self, result, cx| {
                editor.model.saved(result);
                cx.notify();
            },
        )
        .detach();
    }

    // ── Level ───────────────────────────────────────────────────────────

    /// Show or hide the list of levels.
    fn toggle_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_some() || self.model.sequence.level_locked() {
            return;
        }
        let root = engine_state::get_project_path().map(PathBuf::from);
        let selected = self.model.sequence.level.clone().unwrap_or_default();
        let picker = cx.new(|cx| {
            AssetPicker::new(
                selected,
                vec![],
                root,
                vec![AssetQuery::extension("level")],
                window,
                cx,
            )
        });
        let subscription = cx.subscribe_in(
            &picker,
            window,
            |this, picker, _: &AssetPickedEvent, window, cx| {
                let level = picker.read(cx).selected_path().to_string();
                this.picker = None;
                this.model.edit(|s| {
                    s.set_level(level);
                });
                this.open_level(window, cx);
                cx.notify();
            },
        );
        self.picker = Some((picker, subscription));
    }

    /// Open the sequence's level in the level editor.
    fn open_level(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(level), Some(root)) = (
            self.model.sequence.level.clone(),
            engine_state::get_project_path(),
        ) else {
            return;
        };
        let path = PathBuf::from(root).join(level);
        window.dispatch_action(Box::new(OpenFile { path }), cx);
    }

    // ── Cameras ─────────────────────────────────────────────────────────

    /// The bindings that are cameras: they carry one, or a cut shows them.
    fn camera_bindings(&self) -> Vec<Id> {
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
    fn program_camera(&self) -> Option<Id> {
        self.model
            .live_camera()
            .or_else(|| self.camera_bindings().first().copied())
    }

    fn poses(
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

    fn tick_monitors(&mut self, cx: &mut Context<Self>) {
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
    fn aim_program(&mut self) {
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

    /// Play from the window's next frame until playback stops.
    ///
    /// A frame moves the playhead, poses the level and redraws the lanes and
    /// monitor surfaces only: laying the window out again takes most of a
    /// frame. The rest of the panel follows every [`UI_WHILE_PLAYING`] and at
    /// each cut.
    fn play_on_next_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            // A dropped editor ends the loop.
            let _ = editor.update(cx, |editor, cx| editor.play_frame(window, cx));
        });
    }

    fn play_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.model.playing {
            self.last_frame = None;
            cx.notify();
            return;
        }
        profiling::profile_scope!("sequencer::play_frame");
        let now = Instant::now();
        // The window asks for frames more often than the display shows them
        // (each repaint asks for another).
        let display = match refresh_millihertz(window, cx) {
            0 => 1.0 / 60.0,
            mhz => 1000.0 / f64::from(mhz),
        };
        let since = self
            .last_frame
            .map_or(display, |last| (now - last).as_secs_f64());
        if since < display * 0.75 {
            self.play_on_next_frame(window, cx);
            return;
        }
        self.last_frame = Some(now);
        self.model.play_for(since);
        {
            profiling::profile_scope!("sequencer::pose");
            self.model.pose();
        }
        {
            profiling::profile_scope!("sequencer::aim_program");
            self.aim_program();
        }
        let on_air = self.program_camera();
        let stale = now.duration_since(self.ui_drawn.0) >= UI_WHILE_PLAYING;
        if stale || on_air != self.ui_drawn.1 {
            cx.notify();
        } else {
            profiling::profile_scope!("sequencer::redraw_lanes");
            self.redraw_lanes(window, cx);
        }
        self.play_on_next_frame(window, cx);
    }

    /// Present each frame the program monitor publishes, without laying the
    /// window out again.
    fn present_frames(
        &mut self,
        published: Arc<AtomicU64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.presenting {
            return;
        }
        self.presenting = true;
        self.present_next_frame(published, 0, window, cx);
    }

    /// Look for a new monitor frame at each of the window's frames. A timer
    /// beats against the display and drops or doubles frames.
    fn present_next_frame(
        &mut self,
        published: Arc<AtomicU64>,
        last: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            // A dropped editor ends the loop.
            let _ = editor.update(cx, |editor, cx| {
                let now = published.load(Ordering::Acquire);
                if now != last {
                    window.refresh_buffers();
                }
                editor.present_next_frame(published, now, window, cx);
            });
        });
    }

    fn toggle_monitors(&mut self) {
        self.show_monitors ^= true;
        if !self.show_monitors {
            // Off and on again redraws every picture.
            self.monitors.forget();
            self.monitors.close();
        }
    }

    // ── The timeline ────────────────────────────────────────────────────

    fn lane_width(&self) -> f32 {
        self.bounds.get().size.width.as_f32()
    }

    fn lane_height(&self) -> f32 {
        self.bounds.get().size.height.as_f32()
    }

    fn view(&mut self) -> View {
        let width = self.lane_width();
        let duration = self.model.sequence.duration;
        match self.view {
            Some(view) => view,
            // Not fitted until the lanes have a size.
            None if width > 1.0 => *self.view.insert(View::fit(duration, width)),
            None => View::fit(duration, 800.0),
        }
    }

    /// A pointer position in lane pixels.
    fn local(&self, position: Point<Pixels>) -> (f32, f32) {
        let origin = self.bounds.get().origin;
        (
            (position.x - origin.x).as_f32(),
            (position.y - origin.y).as_f32(),
        )
    }

    /// Center the view on the time under `x` of the overview strip.
    fn pan_overview(&mut self, x: f32) {
        let width = self.lane_width().max(1.0);
        let mut view = self.view();
        let t = f64::from(x / width) * self.model.sequence.duration as f64;
        view.start = t - f64::from(width) * 0.5 / view.scale;
        self.view = Some(view);
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let (x, y) = self.local(event.position);
        if y >= self.lane_height() - NAV_HEIGHT {
            self.pan_overview(x);
            self.drag = Some(Drag::Overview);
            cx.notify();
            return;
        }
        let view = self.view();
        let t = view.tick(x);
        let extend = event.modifiers.shift;
        match layout::hit(&self.model.sequence, &self.rows, view, x, y, self.scroll) {
            Hit::Ruler | Hit::CutLane => {
                self.model.playing = false;
                self.model.seek(t);
                self.drag = Some(Drag::Scrub);
            }
            Hit::Cut(index) => {
                self.model.checkpoint();
                self.drag = Some(Drag::Cut { index });
            }
            Hit::Shot(index) => {
                self.model.selected_shot = Some(index);
                self.model.selected.clear();
                self.model.seek(t);
                self.drag = Some(Drag::Scrub);
            }
            Hit::Key(id, channel) => self.grab_keys(vec![id], channel, t, y, extend),
            Hit::Keys(ids) => self.grab_keys(ids, None, t, y, extend),
            Hit::Row(_) | Hit::Empty => {
                self.model.selected_shot = None;
                if !extend {
                    self.model.selected.clear();
                }
                self.drag = Some(Drag::Box {
                    from: (x, y),
                    to: (x, y),
                });
            }
        }
        cx.notify();
    }

    fn grab_keys(&mut self, ids: Vec<Id>, channel: Option<usize>, t: Tick, y: f32, extend: bool) {
        self.model.selected_shot = None;
        let all_selected = ids.iter().all(|id| self.model.selected.contains(id));
        if extend {
            if all_selected {
                self.model.selected.retain(|id| !ids.contains(id));
            } else {
                for id in &ids {
                    if !self.model.selected.contains(id) {
                        self.model.selected.push(*id);
                    }
                }
            }
        } else if !all_selected {
            self.model.selected = ids.clone();
        }
        self.model.checkpoint();
        // The lane's scale as it is now; it must not move under the pointer
        // as the values change.
        let value = channel.and_then(|channel| {
            let sequence = &self.model.sequence;
            let track = sequence.tracks.iter().find(|track| {
                layout::keys_of(sequence, track.id)
                    .iter()
                    .any(|(k, _)| ids.contains(k))
            })?;
            let (low, high) = layout::value_range(sequence, track.id)?;
            Some((channel, y, (high - low) / f64::from(layout::CURVE_HEIGHT)))
        });
        self.drag = Some(Drag::Keys {
            grabbed: t,
            before: Box::new(self.model.sequence.clone()),
            value,
        });
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_none() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_drag(cx);
            return;
        }
        let (x, y) = self.local(event.position);
        let view = self.view();
        let t = view.tick(x);
        if matches!(self.drag, Some(Drag::Overview)) {
            self.pan_overview(x);
            cx.notify();
            return;
        }
        let model = &mut self.model;
        match &mut self.drag {
            Some(Drag::Scrub) => model.seek(t),
            Some(Drag::Cut { index }) => {
                let t = if model.snap {
                    model.sequence.snap(t)
                } else {
                    t
                };
                model.sequence.roll_cut(*index, t);
                model.changed();
            }
            Some(Drag::Keys {
                grabbed,
                before,
                value,
            }) => {
                let mut delta = t - *grabbed;
                if model.snap {
                    delta = before.snap(delta);
                }
                let mut moved = (**before).clone();
                moved.move_keys(&model.selected, delta);
                if let Some((channel, from, per_pixel)) = value {
                    let dv = f64::from(*from - y) * *per_pixel;
                    moved.offset_keys(&model.selected, *channel, dv);
                }
                if moved != model.sequence {
                    model.sequence = moved;
                    model.changed();
                }
            }
            Some(Drag::Box { from, to }) => {
                *to = (x, y);
                model.selected =
                    layout::keys_in(&model.sequence, &self.rows, view, *from, *to, self.scroll);
            }
            Some(Drag::Value {
                track,
                channel,
                x: from_x,
                from,
                per_pixel,
            }) => {
                let pointer = event.position.x.as_f32();
                let value = from.offset(*channel, f64::from(pointer - *from_x) * *per_pixel);
                let (track, t) = (*track, model.time);
                model.sequence.set_key(track, t, value);
                model.changed();
            }
            Some(Drag::Overview) | None => {}
        }
        cx.notify();
    }

    fn finish_drag(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.drag,
            Some(Drag::Keys { .. } | Drag::Cut { .. } | Drag::Value { .. })
        ) {
            self.model.drop_unchanged_checkpoint();
        }
        self.drag = None;
        cx.notify();
    }

    fn scroll_rows(&mut self, by: f32) {
        let rows = layout::height(&layout::lanes(&self.model.sequence, &self.rows));
        let visible = self.lane_height() - HEAD_HEIGHT - NAV_HEIGHT;
        self.scroll = (self.scroll + by).clamp(0.0, (rows - visible).max(0.0));
    }

    fn wheel(&mut self, event: &ScrollWheelEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(20.0));
        let (dx, dy) = (delta.x.as_f32(), delta.y.as_f32());
        let (x, _) = self.local(event.position);
        let mut view = self.view();
        if event.modifiers.shift && !event.modifiers.control {
            // The track list scrolls with the rows.
            self.scroll_rows(-(dx + dy));
            cx.notify();
            return;
        }
        if event.modifiers.control {
            view.pan(-(dx + dy));
        } else {
            view.zoom(f64::from((dy * 0.005).exp()), x);
        }
        self.view = Some(view);
        // Only the lanes change.
        self.redraw_lanes(window, cx);
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let control = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        match (control, key) {
            (true, "z") if event.keystroke.modifiers.shift => self.model.redo(),
            (true, "z") => self.model.undo(),
            (true, "y") => self.model.redo(),
            (true, "s") => self.save(cx),
            (false, "space") => self.toggle_play(),
            (false, "left") => self.model.step(-1),
            (false, "right") => self.model.step(1),
            (false, "up") => self.jump_cut(false),
            (false, "down") => self.jump_cut(true),
            (false, "home") => self.model.seek(0),
            (false, "end") => self.model.seek(self.model.sequence.duration),
            (false, "delete" | "backspace") => self.delete_selection(),
            (false, "s") => self.split_shot(),
            (false, "n") => self.model.snap ^= true,
            (false, "m") => self.add_marker(),
            (false, "c") => self.toggle_selected_curves(),
            (false, "f") => self.view = None,
            (false, digit) => match digit.parse::<usize>() {
                Ok(n @ 1..=9) => self.punch_nth(n - 1),
                _ => return,
            },
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn toggle_play(&mut self) {
        self.model.playing = !self.model.playing;
        if self.model.playing && self.model.time >= self.model.sequence.duration {
            self.model.time = 0;
        }
        self.last_frame = None;
    }

    /// Move to the previous or next cut.
    fn jump_cut(&mut self, forward: bool) {
        let starts = self.model.sequence.shots.iter().map(|s| s.start);
        let t = self.model.time;
        let to = if forward {
            starts
                .filter(|s| *s > t)
                .min()
                .unwrap_or(self.model.sequence.duration)
        } else {
            starts.filter(|s| *s < t).max().unwrap_or(0)
        };
        self.model.seek(to);
    }

    fn split_shot(&mut self) {
        let t = self.model.time;
        self.model.edit(|s| {
            s.split_shot(t);
        });
    }

    fn toggle_curve(&mut self, track: Id) {
        if !self.rows.curves.remove(&track) {
            self.rows.curves.insert(track);
        }
    }

    /// The tracks of the selected keys, as curves or back.
    fn toggle_selected_curves(&mut self) {
        let sequence = &self.model.sequence;
        let tracks: Vec<Id> = sequence
            .tracks
            .iter()
            .filter(|track| {
                layout::keys_of(sequence, track.id)
                    .iter()
                    .any(|(k, _)| self.model.selected.contains(k))
            })
            .map(|t| t.id)
            .collect();
        for track in tracks {
            self.toggle_curve(track);
        }
    }

    /// The value of property track `track` at the playhead.
    fn value_at_playhead(&self, track: Id) -> Option<Value> {
        match &self.model.sequence.track(track)?.data {
            TrackData::Property { keys, .. } => evaluate(keys, self.model.time),
            TrackData::Events(_) => None,
        }
    }

    fn delete_selection(&mut self) {
        if let Some(index) = self.model.selected_shot.take() {
            self.model.edit(|s| s.delete_shot(index));
        } else {
            let selected = std::mem::take(&mut self.model.selected);
            self.model.edit(|s| s.delete_keys(&selected));
        }
    }

    fn add_marker(&mut self) {
        let t = self.model.time;
        let name = format!("Marker {}", self.model.sequence.markers.len() + 1);
        self.model.edit(|s| {
            s.add_marker(t, name);
        });
    }

    fn resize(&mut self, by: Tick) {
        self.model.edit(|s| s.set_duration(s.duration + by));
    }

    /// Cut to the nth camera of the bank (number key n).
    fn punch_nth(&mut self, n: usize) {
        if let Some(camera) = self.camera_bindings().get(n).copied() {
            let t = self.model.time;
            self.model.edit(|s| s.punch_camera(t, camera));
        }
    }

    /// Add a track for `addable`, keyed (or called) at the playhead.
    fn add_track(&mut self, binding: Id, addable: Addable) {
        let t = self.model.time;
        let Some(object) = self.model.object_of(binding).map(str::to_owned) else {
            return;
        };
        let value = match &addable {
            Addable::Property {
                component,
                property,
            } => self.model.scene().and_then(|scene| {
                level::read(
                    &mut scene.write().world,
                    &PropertyRef {
                        object,
                        component: component.clone(),
                        property: property.clone(),
                    },
                )
            }),
            Addable::Event { .. } => None,
        };
        self.rows.collapsed.remove(&binding);
        self.model.edit(|s| match addable {
            Addable::Property {
                component,
                property,
            } => {
                let exists = s.tracks.iter().any(|track| {
                    track.binding == binding
                        && matches!(&track.data, TrackData::Property { component: c, property: p, .. }
                            if *c == component && *p == property)
                });
                if exists {
                    return;
                }
                let track = s.add_track(
                    binding,
                    TrackData::Property {
                        component,
                        property,
                        keys: Vec::new(),
                    },
                );
                if let Some(value) = value {
                    s.set_key(track, t, value);
                }
            }
            Addable::Event { component, method } => {
                let id = s.alloc_id();
                s.add_track(
                    binding,
                    TrackData::Events(vec![EventKey {
                        id,
                        t,
                        component,
                        method,
                        required: false,
                    }]),
                );
            }
        });
    }

    /// Key `track` at the playhead with the value the level has now.
    fn key_from_level(&mut self, track: Id) {
        let Some(found) = self.model.sequence.track(track) else {
            return;
        };
        let TrackData::Property {
            component,
            property,
            ..
        } = &found.data
        else {
            return;
        };
        let Some(object) = self.model.object_of(found.binding).map(str::to_owned) else {
            return;
        };
        let target = PropertyRef {
            object,
            component: component.clone(),
            property: property.clone(),
        };
        let value = self
            .model
            .scene()
            .and_then(|s| level::read(&mut s.write().world, &target));
        let Some(value) = value else {
            self.model.status = "The object or property is not in the open level".into();
            return;
        };
        let t = self.model.time;
        self.model.edit(|s| {
            s.set_key(track, t, value);
        });
    }
}

impl EventEmitter<PanelEvent> for SequencerEditor {}

impl Focusable for SequencerEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Panel for SequencerEditor {
    fn panel_name(&self) -> &'static str {
        "Sequencer"
    }

    fn panel_file_path(&self, _: &App) -> Option<PathBuf> {
        Some(self.model.path.clone())
    }

    fn title(&self, _: &Window, _: &App) -> AnyElement {
        let name = self
            .model
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Sequence");
        let mark = if self.model.dirty { " •" } else { "" };
        div()
            .text_sm()
            .child(format!("{name}{mark}"))
            .into_any_element()
    }

    fn set_active(&mut self, active: bool, _: &mut Window, _: &mut App) {
        self.monitors.set_visible(active);
        // A sub-sequence may have been saved in another tab meanwhile.
        self.stale_nested |= active;
    }

    fn dump(&self, _: &App) -> ui::dock::PanelState {
        ui::dock::PanelState {
            panel_name: self.panel_name().to_string(),
            ..Default::default()
        }
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }
}

impl Render for SequencerEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // `last_frame` is set while the loop runs.
        if self.model.playing && self.last_frame.is_none() {
            self.last_frame = Some(Instant::now());
            self.play_on_next_frame(window, cx);
        }
        if std::mem::take(&mut self.stale_nested) {
            self.reload_nested(cx);
        }
        self.ui_drawn = (Instant::now(), self.program_camera());
        self.model.pose();
        // The viewport answers on its next frame.
        if self.model.waiting_for_viewport() {
            window.request_animation_frame();
        }
        self.monitors.free_retired(window);
        // A rendering panel is a shown one, whether or not the dock said so.
        self.monitors.set_visible(true);
        let monitors = self
            .show_monitors
            .then(|| self.monitor_area(window, cx).into_any_element());
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::key_down))
            .child(self.toolbar(cx))
            .children(self.level_notice(cx))
            .children(monitors)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.side(window, cx))
                    .child(self.lanes(window, cx)),
            )
            .child(self.status_bar(cx))
            .relative()
            .children(self.object_dropdown(cx))
            .when_some(self.picker.as_ref().map(|(p, _)| p.clone()), |d, picker| {
                d.child(
                    div()
                        .absolute()
                        .top(px(38.))
                        .left(px(8.))
                        .w(px(420.))
                        .h(px(420.))
                        .occlude()
                        .bg(cx.theme().background)
                        .border_1()
                        .border_color(cx.theme().border)
                        .rounded(px(6.))
                        .child(picker),
                )
            })
    }
}

/// A second, for the length buttons.
const SECOND: Tick = TICKS_PER_SECOND;
