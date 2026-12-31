//! What the sequence's cameras see: the program monitor and stills of the
//! cameras for the camera bank and the filmstrip.
//!
//! Both are engine render runtimes on the level's own scene, so nothing is
//! copied. Both draw the game's view with the level's render pipeline.
//!
//! Neither draws unless something changed. The program monitor draws when the
//! camera on air or the playhead moves, and now and then otherwise so an edit
//! to the level shows; the thumbnail of the camera on air shows its surface.
//! One more renderer, on demand, visits cameras and reads its frame back, so
//! any number of cameras costs one renderer. Its pictures stay: a filmstrip
//! frame and a camera's thumbnail are drawn once and again only when the
//! camera they show is moved by an edit (the sequence playing it is not an
//! edit). It draws nothing during playback.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use engine_backend::scene::SharedScene;
use engine_backend::services::gpu_renderer::{GpuRenderer, GpuRendererBuilder};
use engine_backend::services::render_runtimes::{
    self, OffscreenTarget, RuntimeDescription, RuntimeHandle, UpdateMode,
};
use engine_backend::subsystems::render::{EditorCameraState, HelioEditorMailbox};
use gpui::{RenderImage, WgpuSurfaceHandle, Window};
use sequencer_format::{Id, Tick, TICKS_PER_SECOND};

const STILL: (u32, u32) = (320, 180);
/// Frames drawn for one still: the temporal passes need a few to settle.
const SETTLE_FRAMES: u32 = 8;
/// A still is given up after this many frames that did not draw the pipeline
/// (it did not build).
const MOST_WAITED: u32 = 900;
/// The span of the sequence one filmstrip still stands for.
const BUCKET: Tick = TICKS_PER_SECOND / 2;
const MOST_STILLS: usize = 240;
/// Ticks between program frames while nothing the sequence knows of changes.
const IDLE_EVERY: u32 = 25;
/// Program frames drawn after a change, for the temporal passes.
const PROGRAM_SETTLE: u32 = 8;

fn engine(scene: &SharedScene) -> Arc<Mutex<GpuRenderer>> {
    let mut renderer = GpuRendererBuilder::new(1, 1)
        .scene_db(Arc::clone(scene))
        .build();
    // A camera's picture is what the game would show.
    renderer.set_editor_overlays(false);
    Arc::new(Mutex::new(renderer))
}

fn runtime(
    origin: &'static str,
    label: &str,
    priority: i32,
    mode: UpdateMode,
    engine: &Arc<Mutex<GpuRenderer>>,
) -> RuntimeHandle {
    render_runtimes::global().create(
        RuntimeDescription {
            label: label.into(),
            origin,
            scene_label: "level".into(),
            priority,
            mode,
        },
        Arc::clone(engine),
    )
}

/// The way to a runtime's renderer that never waits for it. The scheduler
/// holds the renderer's lock while it draws, which is most of the time.
fn mailbox(engine: &Arc<Mutex<GpuRenderer>>) -> Option<HelioEditorMailbox> {
    engine.lock().ok()?.editor_mailbox()
}

struct Program {
    scene: SharedScene,
    #[expect(
        dead_code,
        reason = "keeps the renderer alive while the monitor shows it"
    )]
    engine: Arc<Mutex<GpuRenderer>>,
    mailbox: HelioEditorMailbox,
    runtime: RuntimeHandle,
    surface: WgpuSurfaceHandle,
    frames: Arc<AtomicU64>,
    /// The display's refresh in millihertz (0: unknown).
    refresh: Arc<AtomicU32>,
    /// What the last frames were asked for.
    drawn: Option<(EditorCameraState, (u64, Tick))>,
    idle: u32,
}

struct Job {
    camera: Id,
    picture: Picture,
    settle: Settle,
}

/// The frames a still has had so far, towards [`SETTLE_FRAMES`].
#[derive(Default)]
struct Settle {
    frames: u32,
    waited: u32,
}

impl Settle {
    /// The picture, once enough frames of the whole pipeline are behind it;
    /// `Some(None)` when it is given up.
    fn poll(
        &mut self,
        target: &OffscreenTarget,
        engine: &Mutex<GpuRenderer>,
        runtime: &RuntimeHandle,
    ) -> Option<Option<Vec<u8>>> {
        let pixels = target.take_image()?;
        let ready = engine
            .try_lock()
            .is_ok_and(|mut engine| engine.pipeline_settled());
        if ready {
            self.frames += 1;
        } else {
            self.waited += 1;
        }
        if self.frames >= SETTLE_FRAMES {
            Some(Some(pixels))
        } else if self.waited < MOST_WAITED {
            runtime.request_frames(1);
            None
        } else {
            Some(None)
        }
    }
}

/// One picture from a camera, at a size of its own, on a renderer that lives
/// only as long as this.
pub struct Still {
    engine: Arc<Mutex<GpuRenderer>>,
    runtime: RuntimeHandle,
    target: Arc<OffscreenTarget>,
    settle: Settle,
}

impl Still {
    pub fn new(
        origin: &'static str,
        scene: &SharedScene,
        pipeline: Option<String>,
        pose: EditorCameraState,
        (width, height): (u32, u32),
    ) -> Option<Self> {
        let target = Arc::new(OffscreenTarget::new(width, height)?);
        let engine = engine(scene);
        let mailbox = mailbox(&engine)?;
        mailbox.set_render_pipeline(pipeline);
        mailbox.queue_camera(pose);
        let runtime = runtime(
            origin,
            "Sequencer still",
            0,
            UpdateMode::OnDemand(0),
            &engine,
        );
        runtime.set_output(target.clone());
        runtime.set_visible(true);
        runtime.request_frames(1);
        Some(Self {
            engine,
            runtime,
            target,
            settle: Settle::default(),
        })
    }

    /// The picture as RGBA rows once it is drawn; `Some(None)` when the
    /// pipeline never drew.
    pub fn poll(&mut self) -> Option<Option<Vec<u8>>> {
        self.settle.poll(&self.target, &self.engine, &self.runtime)
    }
}

/// What one capture is for.
#[derive(Clone, Copy)]
enum Picture {
    /// A filmstrip frame of the camera at this pose.
    Film {
        bucket: i64,
        pose: EditorCameraState,
    },
    /// A camera's thumbnail, with the camera where edits have it.
    Tile { rest: EditorCameraState },
}

struct Tile {
    rest: EditorCameraState,
    image: Arc<RenderImage>,
}

/// What there is to draw.
pub struct Wanted<'a> {
    /// Each camera and a time that stands for it.
    pub cameras: &'a [(Id, Tick)],
    /// The filmstrip's frames.
    pub film: &'a [(Id, Tick)],
}

fn same(a: &EditorCameraState, b: &EditorCameraState) -> bool {
    a.position
        .iter()
        .zip(b.position)
        .all(|(a, b)| (a - b).abs() < 1e-3)
        && (a.yaw - b.yaw).abs() < 1e-4
        && (a.pitch - b.pitch).abs() < 1e-4
}

/// Whether `b` is a step from `a` rather than a cut to another shot.
fn near(a: &EditorCameraState, b: &EditorCameraState) -> bool {
    a.position
        .iter()
        .zip(b.position)
        .all(|(a, b)| (a - b).abs() < 2.0)
        && (a.yaw - b.yaw).abs() < 0.3
        && (a.pitch - b.pitch).abs() < 0.3
}

struct Bank {
    scene: SharedScene,
    engine: Arc<Mutex<GpuRenderer>>,
    mailbox: HelioEditorMailbox,
    runtime: RuntimeHandle,
    target: Arc<OffscreenTarget>,
    job: Option<Job>,
}

pub struct Monitors {
    /// The package the renderers belong to: the plugin's root crate.
    origin: &'static str,
    program: Option<Program>,
    bank: Option<Bank>,
    visible: bool,
    /// Each camera's thumbnail.
    tiles: HashMap<Id, Tile>,
    /// Filmstrip frames by camera and time, and the pose each shows.
    film: BTreeMap<(Id, i64), (EditorCameraState, Arc<RenderImage>)>,
    /// The level's render pipeline, which every renderer here takes.
    pipeline: Option<String>,
    /// Replaced images, to be freed from the window's atlas.
    retired: Vec<Arc<RenderImage>>,
}

impl Monitors {
    /// The package these renderers belong to.
    pub fn origin(&self) -> &'static str {
        self.origin
    }

    pub fn new(origin: &'static str) -> Self {
        Self {
            origin,
            program: None,
            bank: None,
            visible: false,
            tiles: HashMap::default(),
            film: BTreeMap::new(),
            pipeline: None,
            retired: Vec::new(),
        }
    }

    /// The surface the program monitor draws into, made on first use.
    pub fn program(
        &mut self,
        scene: &SharedScene,
        window: &mut Window,
        refresh_millihertz: u32,
    ) -> Option<(WgpuSurfaceHandle, Arc<AtomicU64>)> {
        if self
            .program
            .as_ref()
            .is_some_and(|p| !Arc::ptr_eq(&p.scene, scene) || p.surface.is_device_lost())
        {
            self.program = None;
        }
        if self.program.is_none() {
            let surface = window.create_wgpu_surface_with_color_conversion(
                640,
                360,
                wgpu::TextureFormat::Rgba8UnormSrgb,
                gpui::SurfaceColorConversion::LinearToSrgb,
            )?;
            let engine = engine(scene);
            let mailbox = mailbox(&engine)?;
            mailbox.set_render_pipeline(self.pipeline.clone());
            let runtime = runtime(
                self.origin,
                "Sequencer program",
                4,
                UpdateMode::OnDemand(0),
                &engine,
            );
            let frames = Arc::new(AtomicU64::new(0));
            let refresh = Arc::new(AtomicU32::new(0));
            runtime.set_output(Arc::new(ui_helio_viewport::SurfaceTarget::new(
                surface.clone(),
                frames.clone(),
                refresh.clone(),
            )));
            runtime.set_visible(self.visible);
            self.program = Some(Program {
                scene: Arc::clone(scene),
                engine,
                mailbox,
                runtime,
                surface,
                frames,
                refresh,
                drawn: None,
                idle: 0,
            });
        }
        let program = self.program.as_ref()?;
        program.refresh.store(refresh_millihertz, Ordering::Relaxed);
        Some((program.surface.clone(), program.frames.clone()))
    }

    /// Draw with `pipeline`, the level's. Stills drawn with another are
    /// dropped.
    pub fn set_pipeline(&mut self, pipeline: Option<String>) {
        if self.pipeline != pipeline {
            self.pipeline = pipeline;
            self.forget();
        }
        for mailbox in self
            .program
            .iter()
            .map(|p| &p.mailbox)
            .chain(self.bank.iter().map(|b| &b.mailbox))
        {
            mailbox.set_render_pipeline(self.pipeline.clone());
        }
    }

    /// Point the program monitor at `camera` as of `version`, drawing only
    /// when either changed (and now and then, so level edits show).
    pub fn point_program(&mut self, camera: EditorCameraState, version: (u64, Tick)) {
        let Some(program) = &mut self.program else {
            return;
        };
        let changed = program
            .drawn
            .is_none_or(|(pose, v)| v != version || !same(&pose, &camera));
        program.idle += 1;
        if changed {
            // A new version at the same playhead step moves the camera; a cut
            // to somewhere else starts the temporal history over.
            if program.drawn.is_some_and(|(pose, _)| near(&pose, &camera)) {
                program.mailbox.move_camera(camera);
            } else {
                program.mailbox.queue_camera(camera);
            }
            program.drawn = Some((camera, version));
            program.idle = 0;
            program
                .runtime
                .set_mode(UpdateMode::OnDemand(PROGRAM_SETTLE));
        } else if program.idle >= IDLE_EVERY {
            program.idle = 0;
            program.runtime.set_mode(UpdateMode::OnDemand(1));
        }
    }

    /// Drop every picture, so each is drawn again.
    pub fn forget(&mut self) {
        self.retired
            .extend(self.tiles.drain().map(|(_, tile)| tile.image));
        self.retired.extend(
            std::mem::take(&mut self.film)
                .into_values()
                .map(|(_, image)| image),
        );
        if let Some(bank) = &mut self.bank {
            bank.job = None;
        }
        if let Some(program) = &mut self.program {
            program.drawn = None;
        }
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if let Some(program) = &self.program {
            program.runtime.set_visible(visible);
        }
        if let Some(bank) = &self.bank {
            bank.runtime.set_visible(visible);
        }
    }

    /// Free the renderers (monitors hidden, or the level is playing).
    pub fn close(&mut self) {
        self.program = None;
        self.bank = None;
    }

    /// Advance the stills; `pose_at` is where edits have a camera at a time.
    /// Returns whether a picture changed.
    pub fn tick(
        &mut self,
        scene: &SharedScene,
        wanted: Wanted<'_>,
        pose_at: impl Fn(Id, Tick) -> Option<EditorCameraState>,
    ) -> bool {
        // With no pipeline there is nothing to draw but the status screen.
        if !self.visible || self.pipeline.is_none() {
            return false;
        }
        if self
            .bank
            .as_ref()
            .is_some_and(|b| !Arc::ptr_eq(&b.scene, scene))
        {
            self.bank = None;
        }
        if self.bank.is_none() {
            let Some(target) = OffscreenTarget::new(STILL.0, STILL.1) else {
                return false;
            };
            let target = Arc::new(target);
            let engine = engine(scene);
            // A filmstrip frame is one camera, not a dissolve from the last.
            if let Ok(mut engine) = engine.lock() {
                engine.set_view_transitions(false);
            }
            let Some(mailbox) = mailbox(&engine) else {
                return false;
            };
            mailbox.set_render_pipeline(self.pipeline.clone());
            let runtime = runtime(
                self.origin,
                "Sequencer camera stills",
                0,
                UpdateMode::OnDemand(0),
                &engine,
            );
            runtime.set_output(target.clone());
            self.bank = Some(Bank {
                scene: Arc::clone(scene),
                engine,
                mailbox,
                runtime,
                target,
                job: None,
            });
        }
        let Some(bank) = self.bank.as_mut() else {
            return false;
        };
        if let Some(job) = &mut bank.job {
            let Some(done) = job.settle.poll(&bank.target, &bank.engine, &bank.runtime) else {
                return false;
            };
            let (camera, picture) = (job.camera, job.picture);
            bank.job = None;
            let Some(image) = done.and_then(to_image) else {
                return false;
            };
            match picture {
                Picture::Tile { rest } => {
                    let tile = Tile { rest, image };
                    if let Some(old) = self.tiles.insert(camera, tile) {
                        self.retired.push(old.image);
                    }
                }
                Picture::Film { bucket, pose } => {
                    if let Some((_, old)) = self.film.insert((camera, bucket), (pose, image)) {
                        self.retired.push(old);
                    }
                    while self.film.len() > MOST_STILLS {
                        let Some((_, (_, old))) = self.film.pop_first() else {
                            break;
                        };
                        self.retired.push(old);
                    }
                }
            }
            return true;
        }
        let rest = |id: Id| {
            let (_, t) = wanted.cameras.iter().find(|(camera, _)| *camera == id)?;
            pose_at(id, *t)
        };
        let tile_of = |id: Id| {
            let rest = rest(id)?;
            Some((id, rest, Picture::Tile { rest }))
        };
        // Thumbnails never drawn, then filmstrip frames never drawn or of a
        // camera since moved, then thumbnails of cameras since moved.
        let next = wanted
            .cameras
            .iter()
            .find(|(id, _)| !self.tiles.contains_key(id))
            .and_then(|&(id, _)| tile_of(id))
            .or_else(|| {
                wanted.film.iter().find_map(|&(id, t)| {
                    let bucket = t.div_euclid(BUCKET);
                    let pose = pose_at(id, t)?;
                    self.film
                        .get(&(id, bucket))
                        .is_none_or(|(drawn, _)| !same(drawn, &pose))
                        .then_some((id, pose, Picture::Film { bucket, pose }))
                })
            })
            .or_else(|| {
                wanted.cameras.iter().find_map(|&(id, _)| {
                    let tile = self.tiles.get(&id)?;
                    let moved = !same(&tile.rest, &rest(id)?);
                    moved.then(|| tile_of(id)).flatten()
                })
            });
        let Some((camera, pose, picture)) = next else {
            return false;
        };
        bank.mailbox.queue_camera(pose);
        bank.runtime.reset_history();
        bank.runtime.request_frames(1);
        bank.job = Some(Job {
            camera,
            picture,
            settle: Settle::default(),
        });
        false
    }

    pub fn tile(&self, camera: Id) -> Option<Arc<RenderImage>> {
        self.tiles.get(&camera).map(|tile| tile.image.clone())
    }

    /// The still of `camera` nearest `t` within `[from, to)`, or its newest.
    pub fn still(&self, camera: Id, t: Tick, from: Tick, to: Tick) -> Option<Arc<RenderImage>> {
        let range = (camera, from.div_euclid(BUCKET))..=(camera, to.div_euclid(BUCKET));
        let want = t.div_euclid(BUCKET);
        self.film
            .range(range)
            .min_by_key(|((_, bucket), _)| (bucket - want).abs())
            .map(|(_, (_, image))| image.clone())
            .or_else(|| self.tile(camera))
    }

    pub fn free_retired(&mut self, window: &mut Window) {
        for image in self.retired.drain(..) {
            if let Err(error) = window.drop_image(image) {
                tracing::debug!(%error, "could not free a camera still");
            }
        }
    }
}

/// RGBA rows as the image the window draws (BGRA).
fn to_image(mut pixels: Vec<u8>) -> Option<Arc<RenderImage>> {
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    let image = image::RgbaImage::from_raw(STILL.0, STILL.1, pixels)?;
    Some(Arc::new(RenderImage::new(smallvec::smallvec![
        image::Frame::new(image)
    ])))
}
