//! The sequencer's shortcuts: actions, their default keys and what runs them.
//! A project changes the keys in the Keyboard Shortcuts window
//! (`ui_keybindings`).

use std::sync::Once;

use gpui::prelude::*;
use gpui::*;
use plugin_editor_api::{Redo, Undo};
use ui_keybindings::utils::{registry, store::KeybindingStore};

use super::SequencerEditor;
use crate::selection::Selection;

/// The key context of the panel.
pub(super) const CONTEXT: &str = "Sequencer";
/// Where the keys work: in the panel, but not while typing in it.
const BOUND_IN: &str = "Sequencer && !Input";

actions!(
    sequencer,
    [
        /// Play or pause the sequence.
        PlayPause,
        /// Move the playhead back a frame.
        StepBack,
        /// Move the playhead forward a frame.
        StepForward,
        /// Move the playhead to the previous camera cut.
        PreviousCut,
        /// Move the playhead to the next camera cut.
        NextCut,
        /// Move the playhead to the start.
        GoToStart,
        /// Move the playhead to the end.
        GoToEnd,
        /// Delete the selected keys, cuts, tracks and objects.
        DeleteSelection,
        /// Copy the selected keys, cuts, tracks and objects.
        CopySelection,
        /// Copy the selection and delete it.
        CutSelection,
        /// Paste at the playhead.
        PasteClipboard,
        /// Duplicate the selected keys, cuts and tracks.
        DuplicateSelection,
        /// Put the selected objects or tracks in a new folder.
        NewFolder,
        /// Rename the selected folder.
        RenameSelection,
        /// Select every key.
        SelectAll,
        /// Select nothing.
        ClearSelection,
        /// Split the selected clips, or the camera cut, at the playhead.
        SplitCut,
        /// Snap to frames or not.
        ToggleSnap,
        /// Add a marker at the playhead.
        AddMarker,
        /// Show the selected tracks as curves, or back.
        ToggleCurves,
        /// Fit the whole sequence in view, and the selected keys in the curve editor.
        FitView,
        /// Save the sequence.
        Save,
        /// Cut to camera 1 at the playhead.
        CutToCamera1,
        /// Cut to camera 2 at the playhead.
        CutToCamera2,
        /// Cut to camera 3 at the playhead.
        CutToCamera3,
        /// Cut to camera 4 at the playhead.
        CutToCamera4,
        /// Cut to camera 5 at the playhead.
        CutToCamera5,
        /// Cut to camera 6 at the playhead.
        CutToCamera6,
        /// Cut to camera 7 at the playhead.
        CutToCamera7,
        /// Cut to camera 8 at the playhead.
        CutToCamera8,
        /// Cut to camera 9 at the playhead.
        CutToCamera9,
    ]
);

/// The default keys. Undo and redo are the editor's own
/// (`plugin_editor_api::bind_undo_keys`).
fn default_bindings() -> Vec<KeyBinding> {
    let at = Some(BOUND_IN);
    vec![
        KeyBinding::new("space", PlayPause, at),
        KeyBinding::new("left", StepBack, at),
        KeyBinding::new("right", StepForward, at),
        KeyBinding::new("up", PreviousCut, at),
        KeyBinding::new("down", NextCut, at),
        KeyBinding::new("home", GoToStart, at),
        KeyBinding::new("end", GoToEnd, at),
        KeyBinding::new("delete", DeleteSelection, at),
        KeyBinding::new("backspace", DeleteSelection, at),
        KeyBinding::new("secondary-c", CopySelection, at),
        KeyBinding::new("secondary-x", CutSelection, at),
        KeyBinding::new("secondary-v", PasteClipboard, at),
        KeyBinding::new("secondary-d", DuplicateSelection, at),
        KeyBinding::new("secondary-g", NewFolder, at),
        KeyBinding::new("f2", RenameSelection, at),
        KeyBinding::new("secondary-a", SelectAll, at),
        KeyBinding::new("escape", ClearSelection, at),
        KeyBinding::new("s", SplitCut, at),
        KeyBinding::new("n", ToggleSnap, at),
        KeyBinding::new("m", AddMarker, at),
        KeyBinding::new("c", ToggleCurves, at),
        KeyBinding::new("f", FitView, at),
        KeyBinding::new("secondary-s", Save, at),
        KeyBinding::new("1", CutToCamera1, at),
        KeyBinding::new("2", CutToCamera2, at),
        KeyBinding::new("3", CutToCamera3, at),
        KeyBinding::new("4", CutToCamera4, at),
        KeyBinding::new("5", CutToCamera5, at),
        KeyBinding::new("6", CutToCamera6, at),
        KeyBinding::new("7", CutToCamera7, at),
        KeyBinding::new("8", CutToCamera8, at),
        KeyBinding::new("9", CutToCamera9, at),
    ]
}

/// Bind the default keys, once, when the first sequencer opens. The project's
/// overrides are applied over them again, so that they still win.
pub(super) fn bind_default_keys(cx: &mut App) {
    static BOUND: Once = Once::new();
    BOUND.call_once(|| {
        cx.bind_keys(default_bindings());
        let overrides = cx
            .try_global::<KeybindingStore>()
            .map(|store| store.overrides.clone());
        if let Some(overrides) = overrides {
            for warning in registry::apply(&overrides, cx) {
                tracing::warn!("keybindings: {warning}");
            }
        }
    });
}

/// Run `command` when `A` is dispatched in the panel.
fn on<A: Action>(
    panel: Div,
    cx: &mut Context<SequencerEditor>,
    command: impl Fn(&mut SequencerEditor, &mut Context<SequencerEditor>) + 'static,
) -> Div {
    panel.on_action(cx.listener(move |editor, _: &A, _, cx| {
        command(editor, cx);
        cx.notify();
    }))
}

impl SequencerEditor {
    /// `panel`, handling every command.
    pub(super) fn commands(panel: Div, cx: &mut Context<Self>) -> Div {
        let panel = on::<Undo>(panel, cx, |t, _| {
            t.end_drag();
            t.model.undo();
        });
        let panel = on::<Redo>(panel, cx, |t, _| {
            t.end_drag();
            t.model.redo();
        });
        let panel = on::<Save>(panel, cx, Self::save);
        let panel = on::<PlayPause>(panel, cx, |t, _| t.toggle_play());
        let panel = on::<StepBack>(panel, cx, |t, _| t.model.step(-1));
        let panel = on::<StepForward>(panel, cx, |t, _| t.model.step(1));
        let panel = on::<PreviousCut>(panel, cx, |t, _| t.jump_cut(false));
        let panel = on::<NextCut>(panel, cx, |t, _| t.jump_cut(true));
        let panel = on::<GoToStart>(panel, cx, |t, _| t.model.seek(0));
        let panel = on::<GoToEnd>(panel, cx, |t, _| t.model.seek(t.model.sequence.duration));
        let panel = on::<DeleteSelection>(panel, cx, |t, _| {
            t.end_drag();
            t.delete_selection();
        });
        let panel = on::<CopySelection>(panel, cx, |t, cx| {
            t.copy_selection(cx);
        });
        let panel = on::<CutSelection>(panel, cx, |t, cx| {
            t.end_drag();
            t.cut_selection(cx);
        });
        let panel = on::<PasteClipboard>(panel, cx, |t, cx| {
            t.end_drag();
            t.paste(cx);
        });
        let panel = on::<DuplicateSelection>(panel, cx, |t, _| {
            t.end_drag();
            t.duplicate_selection();
        });
        let panel = on::<NewFolder>(panel, cx, |t, _| t.new_folder());
        let panel = panel.on_action(cx.listener(|editor, _: &RenameSelection, window, cx| {
            let selection = &editor.model.selection;
            if let Some(id) = selection
                .folders
                .first()
                .or(selection.bindings.first())
                .copied()
            {
                editor.start_rename(id, window, cx);
                cx.notify();
            }
        }));
        let panel = on::<SelectAll>(panel, cx, |t, _| {
            let all = Selection::all_keys(&t.model.sequence);
            t.model.select(|s| *s = all);
        });
        let panel = on::<ClearSelection>(panel, cx, |t, _| {
            t.model.select(|s| *s = Selection::default());
        });
        // The blade: what is selected, or else the camera cut.
        let panel = on::<SplitCut>(panel, cx, |t, _| {
            if !t.split_selected_spans() {
                t.split_shot();
            }
        });
        let panel = on::<ToggleSnap>(panel, cx, |t, _| t.model.snap ^= true);
        let panel = on::<AddMarker>(panel, cx, |t, _| t.add_marker());
        let panel = on::<ToggleCurves>(panel, cx, |t, _| t.toggle_selected_curves());
        let panel = on::<FitView>(panel, cx, |t, _| {
            t.view = None;
            // The curve editor frames the selected keys.
            t.curves.view = None;
        });
        let panel = on::<CutToCamera1>(panel, cx, |t, _| t.punch_nth(0));
        let panel = on::<CutToCamera2>(panel, cx, |t, _| t.punch_nth(1));
        let panel = on::<CutToCamera3>(panel, cx, |t, _| t.punch_nth(2));
        let panel = on::<CutToCamera4>(panel, cx, |t, _| t.punch_nth(3));
        let panel = on::<CutToCamera5>(panel, cx, |t, _| t.punch_nth(4));
        let panel = on::<CutToCamera6>(panel, cx, |t, _| t.punch_nth(5));
        let panel = on::<CutToCamera7>(panel, cx, |t, _| t.punch_nth(6));
        let panel = on::<CutToCamera8>(panel, cx, |t, _| t.punch_nth(7));
        on::<CutToCamera9>(panel, cx, |t, _| t.punch_nth(8))
    }
}
