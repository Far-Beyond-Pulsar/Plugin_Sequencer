//! The editor's dock: its areas are panels in an engine dock workspace, so
//! they resize, tab together and can be rearranged.
//!
//! The state stays in the one [`SequencerEditor`]; a [`SequencerPanel`] holds
//! it and a [`Kind`], and draws its part. The track list and the lanes are one
//! panel, as their rows must stay aligned, with a resize handle between them.
//!
//! The arrangement is saved, debounced, in the user's app data
//! (`configs/sequencer_layout.json`, rewritten in place) and read back when an
//! editor opens. The View menu brings a closed panel back and resets it all.

use rust_i18n::t;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::*;
use serde::{Deserialize, Serialize};
use ui::dock::{
    register_panel, DockArea, DockAreaState, DockEvent, DockItem, DockPlacement, Panel, PanelEvent,
    PanelInfo, PanelState, PanelView,
};
use ui::resizable::{h_resizable, resizable_panel, ResizablePanelEvent, ResizableState};
use ui::workspace::Workspace;
use ui::{ActiveTheme as _, PixelsExt as _};

use super::{keys, SequencerEditor};
use crate::layout::LABEL_WIDTH;

/// The dock channel the sequencer's panels share; tabs do not move between
/// channels (the other editors use 1 to 9 and 21 to 23).
const DOCK_CHANNEL: u32 = 24;
/// How long the layout must stay unchanged before it is written.
const SAVE_DELAY: Duration = Duration::from_millis(600);
/// A saved layout larger than this is ignored (it is a few KB).
const MAX_LAYOUT_BYTES: usize = 256 * 1024;
/// How narrow and wide the track list can be dragged.
const TRACK_LIST_WIDTHS: (f32, f32) = (220.0, 640.0);

/// The areas of the editor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Kind {
    Program,
    Cameras,
    Details,
    Timeline,
    Curves,
    Render,
}

impl Kind {
    pub(super) const ALL: [Kind; 6] = [
        Kind::Program,
        Kind::Cameras,
        Kind::Details,
        Kind::Timeline,
        Kind::Curves,
        Kind::Render,
    ];

    /// The name saved layouts know the panel by.
    fn name(self) -> &'static str {
        match self {
            Kind::Program => "sequencer-program",
            Kind::Cameras => "sequencer-cameras",
            Kind::Details => "sequencer-details",
            Kind::Timeline => "sequencer-timeline",
            Kind::Curves => "sequencer-curves",
            Kind::Render => "sequencer-render",
        }
    }

    pub(super) fn title(self) -> std::borrow::Cow<'static, str> {
        match self {
            Kind::Program => t!("Panel.Program"),
            Kind::Cameras => t!("Panel.Cameras"),
            Kind::Details => t!("Panel.Details"),
            Kind::Timeline => t!("Panel.Timeline"),
            Kind::Curves => t!("Panel.Curves"),
            Kind::Render => t!("Panel.RenderQueue"),
        }
    }

    /// Where the panel opens when it is shown again.
    fn home(self) -> DockPlacement {
        match self {
            Kind::Program | Kind::Cameras => DockPlacement::Left,
            Kind::Details | Kind::Render => DockPlacement::Right,
            Kind::Timeline | Kind::Curves => DockPlacement::Center,
        }
    }
}

/// What the layout file holds.
#[derive(Serialize, Deserialize)]
struct SavedLayout {
    dock: DockAreaState,
    track_list_width: f32,
}

/// The editor a dock restore is building panels for. Set around
/// `DockArea::load`, which builds each panel through the global registry.
struct Restoring(WeakEntity<SequencerEditor>);

impl Global for Restoring {}

/// One dock panel over the shared editor.
struct SequencerPanel {
    editor: WeakEntity<SequencerEditor>,
    kind: Kind,
    focus: FocusHandle,
    _observe: Option<Subscription>,
}

impl SequencerPanel {
    fn new(editor: WeakEntity<SequencerEditor>, kind: Kind, cx: &mut Context<Self>) -> Self {
        // The editor notifies after every change; the panel redraws with it.
        let observe = editor
            .upgrade()
            .map(|e| cx.observe(&e, |_, _, cx| cx.notify()));
        Self {
            editor,
            kind,
            focus: cx.focus_handle(),
            _observe: observe,
        }
    }

    /// Tell the editor whether the panel is on screen. Deferred: the dock may
    /// say so while the editor is being updated.
    fn shown(&self, shown: bool, cx: &mut App) {
        let (editor, kind) = (self.editor.clone(), self.kind);
        cx.defer(move |cx| {
            let _ = editor.update(cx, |editor, cx| editor.panel_shown(kind, shown, cx));
        });
    }
}

impl EventEmitter<PanelEvent> for SequencerPanel {}

impl Focusable for SequencerPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Panel for SequencerPanel {
    fn panel_name(&self) -> &'static str {
        self.kind.name()
    }

    fn title(&self, _: &Window, _: &App) -> AnyElement {
        div()
            .text_sm()
            .child(self.kind.title().to_string())
            .into_any_element()
    }

    fn dump(&self, _: &App) -> PanelState {
        PanelState {
            panel_name: self.panel_name().to_string(),
            ..Default::default()
        }
    }

    fn inner_padding(&self, _: &App) -> bool {
        false
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut App) {
        self.shown(active, cx);
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut App) {
        self.shown(false, cx);
    }
}

impl Render for SequencerPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(editor) = self.editor.upgrade() else {
            return div().into_any_element();
        };
        let (kind, focus) = (self.kind, self.focus.clone());
        editor.update(cx, |editor, cx| {
            let body = editor.panel_body(kind, window, cx);
            // Its own context, so the keys work in a panel dragged out into
            // a window of its own too.
            SequencerEditor::commands(div(), cx)
                .size_full()
                .track_focus(&focus)
                .key_context(keys::CONTEXT)
                .bg(cx.theme().background)
                .child(body)
                .into_any_element()
        })
    }
}

/// Teaches the dock's registry to build these panels when it restores a
/// layout.
fn register_panels(cx: &mut App) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    for kind in Kind::ALL {
        register_panel(cx, kind.name(), move |_, _, _, _, cx| {
            let editor = cx
                .try_global::<Restoring>()
                .map(|r| r.0.clone())
                .unwrap_or_else(WeakEntity::new_invalid);
            Box::new(cx.new(|cx| SequencerPanel::new(editor, kind, cx)))
        });
    }
}

/// The panel names of the leaves under `state`.
fn leaves<'a>(state: &'a PanelState, out: &mut Vec<&'a str>) {
    match state.info {
        PanelInfo::Panel(_) => out.push(&state.panel_name),
        _ => state.children.iter().for_each(|c| leaves(c, out)),
    }
}

/// The names of every panel in the dock.
fn panel_names(state: &DockAreaState) -> Vec<&str> {
    let mut names = Vec::new();
    leaves(&state.center, &mut names);
    for dock in [&state.left_dock, &state.right_dock, &state.bottom_dock]
        .into_iter()
        .flatten()
    {
        leaves(dock.panel(), &mut names);
    }
    names
}

fn layout_path() -> PathBuf {
    pulsar_install_layout::appdata_dir()
        .join("configs")
        .join("sequencer_layout.json")
}

/// A layout this build can restore: every panel in it is one of ours, and
/// there is one.
fn parse_layout(bytes: &[u8]) -> Option<SavedLayout> {
    if bytes.len() > MAX_LAYOUT_BYTES {
        return None;
    }
    let saved: SavedLayout = serde_json::from_slice(bytes).ok()?;
    let names = panel_names(&saved.dock);
    let known = |n: &&str| Kind::ALL.iter().any(|k| k.name() == *n);
    (!names.is_empty() && names.iter().all(known)).then_some(saved)
}

fn write_layout(saved: &SavedLayout) {
    let path = layout_path();
    let Ok(bytes) = serde_json::to_vec_pretty(saved) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = engine_fs::virtual_fs::create_dir_all(dir);
    }
    if let Err(e) = engine_fs::virtual_fs::write_file_atomically(&path, &bytes) {
        tracing::warn!(
            "sequencer: could not save the layout to {}: {e}",
            path.display()
        );
    }
}

/// The program monitor and camera bank over the timeline, details beside them.
fn default_layout(
    editor: &WeakEntity<SequencerEditor>,
    area: &Entity<DockArea>,
    window: &mut Window,
    cx: &mut App,
) {
    let dock = area.downgrade();
    let tab = |kind: Kind, window: &mut Window, cx: &mut App| {
        let panel: Arc<dyn PanelView> =
            Arc::new(cx.new(|cx| SequencerPanel::new(editor.clone(), kind, cx)));
        DockItem::tabs(vec![panel], Some(0), &dock, window, cx)
    };
    let program = tab(Kind::Program, window, cx);
    let cameras = tab(Kind::Cameras, window, cx);
    // The curves share the timeline's place, a tab behind it.
    let panel = |kind: Kind, cx: &mut App| -> Arc<dyn PanelView> {
        Arc::new(cx.new(|cx| SequencerPanel::new(editor.clone(), kind, cx)))
    };
    let lanes = vec![panel(Kind::Timeline, cx), panel(Kind::Curves, cx)];
    // And the render queue the details'.
    let beside = vec![panel(Kind::Details, cx), panel(Kind::Render, cx)];
    let details = DockItem::tabs(beside, Some(0), &dock, window, cx);
    let timeline = DockItem::tabs(lanes, Some(0), &dock, window, cx);
    let top = DockItem::split_with_sizes(
        Axis::Horizontal,
        vec![program, cameras, details],
        vec![None, Some(px(330.0)), Some(px(270.0))],
        &dock,
        window,
        cx,
    );
    let all = DockItem::split_with_sizes(
        Axis::Vertical,
        vec![top, timeline],
        vec![Some(px(280.0)), None],
        &dock,
        window,
        cx,
    );
    area.update(cx, |area, cx| area.set_center(all, window, cx));
}

impl SequencerEditor {
    /// What one panel shows.
    fn panel_body(
        &mut self,
        kind: Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match kind {
            Kind::Program => self.program_monitor(window, cx).into_any_element(),
            Kind::Cameras => self.camera_bank(window, cx).into_any_element(),
            Kind::Details => self.details(cx).into_any_element(),
            Kind::Timeline => self.timeline(window, cx).into_any_element(),
            Kind::Curves => self.curve_editor(window, cx).into_any_element(),
            Kind::Render => self.render_queue(cx).into_any_element(),
        }
    }

    /// The track list and the lanes, with a resize handle between them.
    fn timeline(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (narrow, wide) = TRACK_LIST_WIDTHS;
        let width = self.track_list_width;
        let side = self.side(window, cx).into_any_element();
        let lanes = self.lanes(window, cx).into_any_element();
        h_resizable("seq-timeline-split")
            .state(self.split.clone())
            .child(
                resizable_panel()
                    .size(px(width))
                    .size_range(px(narrow)..px(wide))
                    .child(side),
            )
            .child(resizable_panel().child(lanes))
    }

    fn dock_area(&self, cx: &App) -> Option<Entity<DockArea>> {
        self.workspace
            .as_ref()
            .map(|w| w.read(cx).dock_area().clone())
    }

    /// Put the saved arrangement in the dock, or the default, and keep saving
    /// it as it changes.
    pub(super) fn build_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        register_panels(cx);
        let editor = cx.entity().downgrade();
        let workspace = cx.new(|cx| {
            Workspace::new_with_channel(
                "sequencer-workspace",
                ui::dock::DockChannel(DOCK_CHANNEL),
                window,
                cx,
            )
        });
        let area = workspace.read(cx).dock_area().clone();
        let saved = engine_fs::virtual_fs::read_file(&layout_path())
            .ok()
            .and_then(|bytes| parse_layout(&bytes));
        let restored = saved.is_some_and(|saved| {
            let (narrow, wide) = TRACK_LIST_WIDTHS;
            self.track_list_width = saved.track_list_width.clamp(narrow, wide);
            cx.set_global(Restoring(editor.clone()));
            DockArea::load(&area, saved.dock, window, cx).is_ok()
        });
        if !restored {
            default_layout(&editor, &area, window, cx);
        }
        let dock_events = cx.subscribe(&area, |this, _, event: &DockEvent, cx| {
            if matches!(event, DockEvent::LayoutChanged) {
                this.schedule_layout_save(cx);
            }
        });
        let split_events = cx.subscribe(&self.split, |this, split, _: &ResizablePanelEvent, cx| {
            if let Some(width) = split.read(cx).sizes().first() {
                this.track_list_width = width.as_f32();
                this.schedule_layout_save(cx);
            }
        });
        self.workspace = Some(workspace);
        self.layout_events = vec![dock_events, split_events];
    }

    /// Back to the default arrangement: the saved one is deleted, and the next
    /// render builds the dock afresh.
    pub(super) fn reset_layout(&mut self, cx: &mut Context<Self>) {
        self.layout_save = None;
        self.layout_events.clear();
        let _ = engine_fs::virtual_fs::delete_path(&layout_path());
        self.workspace = None;
        self.shown.clear();
        self.track_list_width = LABEL_WIDTH;
        self.split = ResizableState::new(cx);
    }

    /// Open `kind` where it belongs, unless it is in the dock already.
    pub(super) fn show_panel(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        let Some(area) = self.dock_area(cx) else {
            return;
        };
        if panel_names(&area.read(cx).dump(cx)).contains(&kind.name()) {
            self.model.status = t!("Panel.AlreadyOpen", panel = kind.title()).to_string();
            return;
        }
        let editor = cx.entity().downgrade();
        let panel: Arc<dyn PanelView> =
            Arc::new(cx.new(|cx| SequencerPanel::new(editor, kind, cx)));
        area.update(cx, |area, cx| {
            area.add_panel(panel, kind.home(), None, window, cx)
        });
    }

    /// Whether a monitor is on screen; with neither, nothing is rendered.
    pub(super) fn monitors_shown(&self) -> bool {
        self.shown.contains(&Kind::Program) || self.shown.contains(&Kind::Cameras)
    }

    fn panel_shown(&mut self, kind: Kind, shown: bool, cx: &mut Context<Self>) {
        if shown {
            self.shown.insert(kind);
        } else {
            self.shown.remove(&kind);
        }
        self.monitors.set_visible(self.monitors_shown());
        // With no monitor left in the dock, free their renderers.
        let closed = !self.monitors_shown()
            && self.dock_area(cx).is_some_and(|area| {
                let state = area.read(cx).dump(cx);
                let names = panel_names(&state);
                !names.contains(&Kind::Program.name()) && !names.contains(&Kind::Cameras.name())
            });
        if closed {
            self.monitors.forget();
            self.monitors.close();
        }
        cx.notify();
    }

    /// Write the layout once it has stopped changing.
    fn schedule_layout_save(&mut self, cx: &mut Context<Self>) {
        self.layout_save = Some(ui_common::after_pause(SAVE_DELAY, cx, |editor, cx| {
            if let Some(area) = editor.dock_area(cx) {
                write_layout(&SavedLayout {
                    dock: area.read(cx).dump(cx),
                    track_list_width: editor.track_list_width,
                });
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use ui::dock::{DockAreaState, PanelInfo, PanelState};

    use super::{parse_layout, Kind, SavedLayout, MAX_LAYOUT_BYTES};

    fn saved(panel: &str) -> Vec<u8> {
        let leaf = PanelState {
            panel_name: panel.into(),
            info: PanelInfo::Panel(serde_json::Value::Null),
            ..PanelState::default()
        };
        let dock = DockAreaState {
            center: leaf,
            ..DockAreaState::default()
        };
        serde_json::to_vec(&SavedLayout {
            dock,
            track_list_width: 300.0,
        })
        .unwrap()
    }

    #[test]
    fn only_a_layout_of_the_sequencers_panels_is_restored() {
        for kind in Kind::ALL {
            assert!(parse_layout(&saved(kind.name())).is_some(), "{kind:?}");
        }
        assert!(parse_layout(&saved("level-viewport")).is_none());
        assert!(parse_layout(b"{}").is_none());
        assert!(parse_layout(&vec![b' '; MAX_LAYOUT_BYTES + 1]).is_none());
    }
}
