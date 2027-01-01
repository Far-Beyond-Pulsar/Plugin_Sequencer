//! The file and its level: reading, saving and the level picker.

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::*;
use plugin_editor_api::actions::OpenFile;
use ui_common::in_task::InTask as _;
use ui_common::{AssetPickedEvent, AssetPicker, AssetQuery};

use super::{task, SequencerEditor};
use crate::model;

impl SequencerEditor {
    /// Read the sub-sequence files again, off the UI thread.
    pub(super) fn reload_nested(&mut self, cx: &mut Context<Self>) {
        if self.model.loading || self.model.sequence.subsequences.is_empty() {
            return;
        }
        let sequence = self.model.sequence.clone();
        self.reading_nested = true;
        self._reload = Some(cx.try_in_task(
            task("Read sub-sequences"),
            move |_| model::read_nested(&sequence, sequencer_runtime::session::read),
            |editor: &mut Self, nested, cx| {
                editor.reading_nested = false;
                if let Ok(nested) = nested {
                    editor.model.set_nested(nested);
                }
                cx.notify();
            },
        ));
    }

    /// Write the sequence, off the UI thread.
    pub(super) fn save(&mut self, cx: &mut Context<Self>) {
        let Some(json) = self.model.start_save() else {
            return;
        };
        let path = self.model.path.clone();
        cx.try_in_task(
            task("Save sequence"),
            move |_| {
                engine_fs::virtual_fs::save_file(&path, json.as_bytes())
                    .map_err(|e| format!("{e:#}"))
            },
            |editor: &mut Self, result, cx| {
                let result = result.unwrap_or_else(|failed| Err(failed.to_string()));
                editor.model.saved(result);
                cx.notify();
            },
        )
        .detach();
    }

    // ── Level ───────────────────────────────────────────────────────────

    /// Show or hide the list of levels.
    pub(super) fn toggle_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    pub(super) fn open_level(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(level), Some(root)) = (
            self.model.sequence.level.clone(),
            engine_state::get_project_path(),
        ) else {
            return;
        };
        let path = PathBuf::from(root).join(level);
        window.dispatch_action(Box::new(OpenFile { path }), cx);
    }
}
