//! The file and its level: reading, saving and the level picker.

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::*;
use plugin_editor_api::actions::OpenFile;
use ui_common::document_io;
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
        // How it went is in the status line.
        drop(self.save_then(false, cx));
    }

    /// With `keep_theirs`, a file someone else wrote since it was read is not
    /// replaced.
    pub(super) fn save_then(
        &mut self,
        keep_theirs: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), String>> {
        let Some(json) = self.model.start_save() else {
            return Task::ready(Err(self.model.status.to_string()));
        };
        let seen = self.seen.clone();
        self.writing += 1;
        document_io::write_then(
            cx,
            self.model.path.clone(),
            move |path| {
                if keep_theirs {
                    seen.check(path, json.as_bytes())?;
                }
                engine_fs::virtual_fs::save_file(path, json.as_bytes())
                    .map_err(|e| format!("{e:#}"))?;
                seen.note(json.as_bytes());
                Ok(())
            },
            |editor: &mut Self, result, cx| {
                editor.writing -= 1;
                editor.model.saved(result.clone());
                cx.notify();
            },
        )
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
