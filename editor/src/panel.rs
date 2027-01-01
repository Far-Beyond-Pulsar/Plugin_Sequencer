//! The sequencer editor: its state and how the panel is put together. What
//! the user does to it is in `commands`, `keys` and `pointer`; `document`,
//! `playback` and `cameras` run it. The views are `chrome` (toolbar,
//! monitors, details, status), `side` (the track list) and `timeline` (the
//! painted lanes).

mod cameras;
mod chrome;
mod clips;
mod commands;
mod curves;
mod dissolve;
mod dock;
mod document;
mod keys;
pub(crate) mod mcp;
mod objects;
mod playback;
mod pointer;
mod record;
mod render_queue;
mod roles;
mod side;
mod span_details;
mod subsequences;
mod timeline;
mod world;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::prelude::*;
use gpui::*;
use sequencer_format::{Id, Sequence, Tick, Value, TICKS_PER_SECOND};
use ui::dock::{Panel, PanelEvent};
use ui::input::InputState;
use ui::resizable::ResizableState;
use ui::workspace::Workspace;
use ui::{v_flex, ActiveTheme};
use ui_common::document_io::Seen;
use ui_common::in_task::InTask as _;
use ui_common::AssetPicker;
use ui_gpu_canvas::GpuCanvas;

use crate::layout::{Rows, SubPart, View, LABEL_WIDTH};
use crate::model::{self, Model, Nested};
use crate::monitor::Monitors;
use crate::selection::Selection;

/// A drag in progress. An edit restarts from `before` on every move, so keys
/// passed over are not replaced.
enum Drag {
    Scrub,
    /// A clip or subtitle: moving, trimming, slipping or fading.
    Span(clips::SpanDrag),
    Keys {
        grabbed: Tick,
        before: Arc<Sequence>,
        /// In a curve lane: the channel, where it was grabbed and the value a
        /// pixel is worth.
        value: Option<(usize, f32, f64)>,
        /// The keys grabbed.
        ids: BTreeSet<Id>,
        /// Alt: copies move and the originals stay.
        copy: bool,
    },
    /// Alt-dragging a cut, to lay a copy of it elsewhere.
    CopyShot {
        grabbed: Tick,
        span: (Tick, Tick),
        camera: Id,
        before: Arc<Sequence>,
    },
    /// Moving or trimming a sub-sequence's clip.
    Sub {
        id: Id,
        part: SubPart,
        grabbed: Tick,
        before: Arc<Sequence>,
    },
    /// Dragging rows of the track list onto another row.
    Rows {
        /// The objects, tracks and folders dragged.
        ids: BTreeSet<Id>,
        /// Alt: copies of the tracks go there.
        copy: bool,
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
    /// The handle that ends shot `index`'s dissolve.
    Dissolve {
        index: usize,
    },
    /// A handle beside the selected keys, scaling their times.
    Retime {
        /// The time kept, and the one under the handle.
        anchor: Tick,
        edge: Tick,
        /// Where the pointer took hold.
        grabbed: Tick,
        ids: BTreeSet<Id>,
        before: Arc<Sequence>,
    },
    Box {
        from: (f32, f32),
        to: (f32, f32),
        /// The selection the box adds to.
        held: Arc<Selection>,
    },
    /// Panning with the overview strip.
    Overview,
}

pub struct SequencerEditor {
    /// Reading the file; dropped with the editor.
    _load: Task<()>,
    /// Read the sub-sequence files again: they may have been saved since.
    stale_nested: bool,
    /// Reading them now.
    reading_nested: bool,
    _reload: Option<Task<()>>,
    /// Advances the camera stills.
    _monitor_clock: Task<()>,
    model: Model,
    view: Option<View>,
    scroll: f32,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The curve lane ranges, and the sequence revision they are of.
    ranges: (u64, Arc<HashMap<Id, (f64, f64)>>),
    /// The GPU surface the lanes are drawn into.
    canvas: Rc<RefCell<GpuCanvas>>,
    drag: Option<Drag>,
    /// Auto-key, the armed objects and the take running.
    record: record::RecordState,
    /// The Render Queue panel's state.
    render: render_queue::RenderState,
    /// The curve editor panel's state.
    curves: curves::Curves,
    rows: Rows,
    monitors: Monitors,
    /// The dock the panels are in, made on the first render.
    workspace: Option<Entity<Workspace>>,
    /// The panels on screen.
    shown: HashSet<dock::Kind>,
    /// The handle between the track list and the lanes.
    split: Entity<ResizableState>,
    track_list_width: f32,
    /// Watch the dock and the handle, to save the layout.
    layout_events: Vec<Subscription>,
    layout_save: Option<Task<()>>,
    /// The room the program monitor's picture has.
    program_room: Rc<Cell<Size<Pixels>>>,
    /// Whether monitor frames are being presented (`present_frames`).
    presenting: bool,
    /// When the panel was last laid out, and the camera on air then.
    ui_drawn: (Instant, Option<Id>),
    /// Which bindings' objects carry a camera, as of the last look.
    cameras: HashMap<Id, bool>,
    search: Option<(Entity<InputState>, Subscription)>,
    /// The folder whose name is being typed.
    rename: Option<(Id, Entity<InputState>, Subscription)>,
    /// The subtitle, marker or option text being typed in the inspector.
    span_input: Option<span_details::SpanInput>,
    object_menu: Option<objects::ObjectMenu>,
    /// The level list, while it is open.
    picker: Option<(Entity<AssetPicker>, Subscription)>,
    last_frame: Option<Instant>,
    focus_handle: FocusHandle,
    /// What the file held when it was last read or written here.
    seen: Seen,
    /// Saves handed over that are not on disk yet.
    writing: usize,
    me: WeakEntity<Self>,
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
    pub fn new(path: PathBuf, origin: &'static str, cx: &mut Context<Self>) -> Self {
        keys::bind_default_keys(cx);
        let read = path.clone();
        let seen = Seen::default();
        let noted = seen.clone();
        let load = cx.in_task(
            task("Open sequence"),
            move |_| {
                noted.note_file(&read);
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
                .update(cx, |editor, cx| {
                    editor.tick_render(cx);
                    editor.tick_record(cx);
                    editor.tick_monitors(cx)
                })
                .is_err()
            {
                break;
            }
        });
        Self {
            seen,
            writing: 0,
            me: cx.weak_entity(),
            _load: load,
            stale_nested: false,
            reading_nested: false,
            _reload: None,
            _monitor_clock: clock,
            model: Model::opening(path),
            view: None,
            scroll: 0.0,
            bounds: Rc::new(Cell::new(Bounds::default())),
            ranges: Default::default(),
            canvas: Rc::default(),
            drag: None,
            record: Default::default(),
            render: Default::default(),
            curves: Default::default(),
            rows: Rows::default(),
            monitors: Monitors::new(origin),
            workspace: None,
            shown: HashSet::new(),
            split: ResizableState::new(cx),
            track_list_width: LABEL_WIDTH,
            layout_events: Vec::new(),
            layout_save: None,
            program_room: Rc::default(),
            presenting: false,
            ui_drawn: (Instant::now(), None),
            cameras: HashMap::new(),
            search: None,
            rename: None,
            span_input: None,
            picker: None,
            object_menu: None,
            last_frame: None,
            focus_handle: cx.focus_handle(),
        }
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

    fn tab_unsaved(&self, _: &App) -> bool {
        self.model.dirty || self.writing > 0
    }

    fn can_save_tab(&self, _: &App) -> bool {
        self.model.can_save()
    }

    fn save_tab(&mut self, _: &mut Window, cx: &mut App) -> ui::dock::SaveTab {
        ui_common::document_io::save_later(self.me.clone(), cx, |editor, cx| {
            editor.save_then(true, cx)
        })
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
        let unread = !self.reading_nested && self.model.unread_nested();
        if std::mem::take(&mut self.stale_nested) || unread {
            self.reload_nested(cx);
        }
        self.ui_drawn = (Instant::now(), self.program_camera());
        self.model.pose();
        // The viewport answers on its next frame.
        if self.model.waiting_for_viewport() || self.model.waiting_for_spawns() {
            window.request_animation_frame();
        }
        self.monitors.free_retired(window);
        // A rendering panel is a shown one, whether or not the dock said so.
        self.monitors.set_visible(self.monitors_shown());
        if self.workspace.is_none() {
            self.build_workspace(window, cx);
        }
        let workspace = self.workspace.clone();
        Self::commands(v_flex(), cx)
            .size_full()
            .bg(cx.theme().background)
            .track_focus(&self.focus_handle)
            .key_context(keys::CONTEXT)
            .child(self.toolbar(cx))
            .children(self.level_notice(cx))
            .child(div().flex_1().min_h_0().w_full().children(workspace))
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
                        .rounded(cx.theme().radius)
                        .child(picker),
                )
            })
    }
}

/// A second, for the length buttons.
const SECOND: Tick = TICKS_PER_SECOND;
