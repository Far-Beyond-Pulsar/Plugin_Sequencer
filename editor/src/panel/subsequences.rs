//! Sub-sequences in the editor: adding one, moving and trimming its clip,
//! opening it, and its takes.

use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::*;
use plugin_editor_api::actions::OpenFile;
use sequencer_format::{next_take_path, Id, Sequence, SubSequence, Tick, TICKS_PER_SECOND};
use ui::button::{Button, ButtonVariants as _};
use ui::popup_menu::{PopupMenu, PopupMenuExt as _};
use ui::{h_flex, ActiveTheme, IconName, Selectable as _, Sizable as _};
use ui_common::in_task::InTask as _;
use ui_common::{AssetPickedEvent, AssetPicker, AssetQuery};

use super::{task, Drag, SequencerEditor};
use crate::layout::{self, Row, SubClip, SubPart, HEAD_HEIGHT};
use crate::selection::{Kind, Selection};

/// The rates the details panel offers.
const RATES: [f64; 5] = [0.25, 0.5, 1.0, 2.0, 4.0];

/// The file's name without its folders and extension.
pub(super) fn file_label(path: &str) -> &str {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.strip_suffix(".sequence").unwrap_or(name)
}

pub(super) fn on_disk(path: &str) -> Result<PathBuf, String> {
    let root = engine_state::get_project_path().ok_or("no project is open")?;
    Ok(PathBuf::from(root).join(path))
}

/// Where a new take comes from.
#[derive(Clone, Copy)]
pub(super) enum NewTake {
    Empty,
    /// A copy of the take playing.
    Duplicate,
}

impl SequencerEditor {
    /// The clip of each sub-sequence, as the timeline draws it.
    pub(super) fn sub_clips(&self) -> Vec<SubClip> {
        self.model
            .sequence
            .subsequences
            .iter()
            .map(|sub| {
                let duration = self.model.child_duration(&sub.path);
                let length = duration.map_or(sub.length.unwrap_or(2 * TICKS_PER_SECOND), |d| {
                    sub.length(d)
                });
                let name = file_label(&sub.path);
                SubClip {
                    id: sub.id,
                    start: sub.start,
                    end: sub.start + length,
                    label: if sub.takes.is_empty() {
                        name.to_owned()
                    } else {
                        format!("{name}  (take {})", sub.take_number())
                    },
                    missing: duration.is_none(),
                }
            })
            .collect()
    }

    /// A press on a sub-sequence's row. False when it is not on the clip.
    pub(super) fn grab_sub(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (x, y) = self.local(event.position);
        let view = self.view();
        let y = y - HEAD_HEIGHT + self.scroll;
        let lanes = layout::lanes(&self.model.sequence, &self.rows);
        let Some(Row::Sub(id)) = lanes
            .iter()
            .find(|l| y >= l.top && y < l.top + l.height)
            .map(|l| l.row)
        else {
            return false;
        };
        let clips = self.sub_clips();
        let Some(part) = clips
            .iter()
            .find(|c| c.id == id)
            .and_then(|c| c.hit(view, x))
        else {
            return false;
        };
        self.model
            .select(|s| s.click(Kind::Section, &[id], event.modifiers.shift));
        if event.click_count == 2 {
            self.open_sub(id, window, cx);
        } else {
            self.model.begin();
            self.drag = Some(Drag::Sub {
                id,
                part,
                grabbed: view.tick(x),
                before: self.model.sequence.clone(),
            });
        }
        true
    }

    /// Move or trim the clip being dragged to the pointer at `t`.
    pub(super) fn drag_sub(&mut self, t: Tick) {
        let Some(Drag::Sub {
            id,
            part,
            grabbed,
            before,
        }) = &self.drag
        else {
            return;
        };
        let (id, part, delta) = (*id, *part, t - *grabbed);
        let mut moved = Sequence::clone(before);
        let Some(sub) = moved.subsequence(id) else {
            return;
        };
        let (start, path) = (sub.start, sub.path.clone());
        let duration = self.model.child_duration(&path);
        let snap = |t: Tick| if self.model.snap { moved.snap(t) } else { t };
        match (part, duration) {
            (SubPart::Body, _) => {
                let to = snap(start + delta);
                moved.move_subsequence(id, to);
            }
            (SubPart::Start, Some(duration)) => {
                let to = snap(start + delta);
                moved.trim_subsequence_start(id, to, duration);
            }
            (SubPart::End, Some(duration)) => {
                let to = snap(start + sub.length(duration) + delta);
                moved.trim_subsequence_end(id, to, duration);
            }
            // A file that cannot be read cannot be trimmed.
            _ => {}
        }
        if moved != *self.model.sequence {
            self.model.sequence = Arc::new(moved);
            self.model.changed();
        }
    }

    /// Add the file at project path `path` at the playhead.
    pub(super) fn add_sub(&mut self, path: String) -> bool {
        let own = on_disk(&path).is_ok_and(|p| p == self.model.path);
        if own {
            self.model.status = "A sequence cannot hold itself".into();
            return false;
        }
        let at = self.model.time;
        self.model.edit_selecting(|s| {
            let id = s.add_subsequence(path, at);
            Some(Selection {
                sections: [id].into(),
                ..Selection::default()
            })
        });
        true
    }

    /// Show or hide the list of sequence files.
    pub(super) fn toggle_sub_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.take().is_some() {
            return;
        }
        let root = engine_state::get_project_path().map(PathBuf::from);
        let picker = cx.new(|cx| {
            AssetPicker::new(
                String::new(),
                vec![],
                root,
                vec![AssetQuery::extension("sequence")],
                window,
                cx,
            )
        });
        let subscription = cx.subscribe_in(
            &picker,
            window,
            |this, picker, _: &AssetPickedEvent, _, cx| {
                let path = picker.read(cx).selected_path().to_string();
                this.picker = None;
                this.add_sub(path);
                cx.notify();
            },
        );
        self.picker = Some((picker, subscription));
    }

    /// Open the take playing in its own tab.
    pub(super) fn open_sub(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sub) = self.model.sequence.subsequence(id) else {
            return;
        };
        match on_disk(&sub.path) {
            Ok(path) => window.dispatch_action(Box::new(OpenFile { path }), cx),
            Err(error) => self.model.status = error,
        }
    }

    pub(super) fn switch_take(&mut self, id: Id, path: &str) {
        self.model.edit(|s| s.switch_take(id, path));
    }

    /// Write a new take file beside the one playing and switch to it. Undoing
    /// takes it off the clip; the file stays. The file is written off the UI
    /// thread: the receiver hears the take's path once its undo step is in the
    /// history, or why there is none.
    pub(super) fn new_take(
        &mut self,
        id: Id,
        from: NewTake,
        cx: &mut Context<Self>,
    ) -> Receiver<Result<String, String>> {
        let (done, landed) = std::sync::mpsc::channel();
        let Some(sub) = self.model.sequence.subsequence(id).cloned() else {
            return landed;
        };
        let level = self.model.sequence.level.clone();
        let fps = self.model.sequence.fps;
        cx.in_task(
            task("New take"),
            move |_| write_take(&sub, from, level, fps),
            move |editor: &mut Self, written: Result<String, String>, cx| {
                let added = written.and_then(|path| {
                    editor.model.edit(|s| s.add_take(id, path.clone()));
                    editor.stale_nested = true;
                    match editor.model.sequence.subsequence(id) {
                        Some(sub) if sub.path == path => Ok(path),
                        _ => Err(format!("the sub-sequence is gone; {path} was written")),
                    }
                });
                if let Err(error) = &added {
                    editor.model.status = format!("No new take: {error}");
                }
                // Only a tool call waits for it.
                _ = done.send(added);
                cx.notify();
            },
        )
        .detach();
        landed
    }

    /// The takes, the take commands and Open, for a clip's row or details.
    pub(super) fn take_menu(&self, id: Id, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let number = self
            .model
            .sequence
            .subsequence(id)
            .map_or(1, SubSequence::take_number);
        Button::new(("seq-takes", id as usize))
            .label(format!("Take {number}"))
            .tooltip("Takes: switch, make a new one or duplicate")
            .ghost()
            .xsmall()
            .dropdown_caret(true)
            .popup_menu(move |menu, _, cx| take_items(menu, &entity, id, cx))
    }

    /// The details of the one sub-sequence selected.
    pub(super) fn sub_details(
        &self,
        body: Stateful<Div>,
        id: Id,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let Some(sub) = self.model.sequence.subsequence(id) else {
            return body;
        };
        let sequence = &self.model.sequence;
        let muted = cx.theme().muted_foreground;
        let duration = self.model.child_duration(&sub.path);
        let line = |text: String| div().text_color(muted).child(text);
        let rate = sub.rate();
        let mut rates = h_flex().gap_1().flex_wrap().child("Rate");
        for (index, preset) in RATES.into_iter().enumerate() {
            rates = rates.child(
                Button::new(("seq-rate", index))
                    .label(format!("{preset}×"))
                    .ghost()
                    .xsmall()
                    .selected(rate == preset)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model.edit(|s| s.set_subsequence_rate(id, preset));
                        cx.notify();
                    })),
            );
        }
        body.child(format!("Sub-sequence › {}", file_label(&sub.path)))
            .child(line(sub.path.clone()))
            .child(line(format!("Starts {}", sequence.timecode(sub.start))))
            .child(line(match duration {
                Some(d) => format!("Length {}", sequence.timecode(sub.length(d))),
                None => "The file could not be read".into(),
            }))
            .child(line(format!("Offset {}", sequence.timecode(sub.offset))))
            .child(rates)
            .child(self.take_menu(id, cx))
            .child(
                Button::new("seq-sub-open")
                    .icon(IconName::ExternalLink)
                    .label("Open")
                    .tooltip("Open the sub-sequence (double-click its clip)")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_sub(id, window, cx);
                    })),
            )
            .child(
                Button::new("seq-sub-delete")
                    .label("Delete")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.delete_selection();
                        cx.notify();
                    })),
            )
    }
}

/// The menu entries of a clip's takes.
pub(super) fn take_items(
    mut menu: PopupMenu,
    entity: &Entity<SequencerEditor>,
    id: Id,
    cx: &App,
) -> PopupMenu {
    let Some(sub) = entity.read(cx).model.sequence.subsequence(id) else {
        return menu;
    };
    for (index, path) in sub.take_list().into_iter().enumerate() {
        let mark = if path == sub.path { "✓" } else { "  " };
        let label = format!("{mark} {}. {}", index + 1, file_label(path));
        let (entity, path) = (entity.clone(), path.to_owned());
        menu = menu.menu_handler(label, move |_, cx| {
            entity.update(cx, |this, cx| {
                this.switch_take(id, &path);
                cx.notify();
            });
        });
    }
    for (label, from) in [
        ("New take", NewTake::Empty),
        ("Duplicate take", NewTake::Duplicate),
    ] {
        let entity = entity.clone();
        menu = menu.menu_handler(label, move |_, cx| {
            entity.update(cx, |this, cx| this.new_take(id, from, cx));
        });
    }
    let entity = entity.clone();
    menu.menu_handler("Open", move |window, cx| {
        entity.update(cx, |this, cx| this.open_sub(id, window, cx));
    })
}

/// Make the take's file, off the UI thread. Returns its project path.
fn write_take(
    sub: &SubSequence,
    from: NewTake,
    level: Option<String>,
    fps: u32,
) -> Result<String, String> {
    let path = next_take_path(&sub.path, |candidate| {
        sub.takes.iter().any(|t| t == candidate)
            || on_disk(candidate).is_ok_and(|p| engine_fs::virtual_fs::exists(&p).unwrap_or(false))
    });
    let json = match from {
        NewTake::Duplicate => {
            let bytes = engine_fs::virtual_fs::read_file(&on_disk(&sub.path)?)
                .map_err(|e| format!("{e:#}"))?;
            Sequence::from_json(&bytes)?.to_json()?
        }
        NewTake::Empty => {
            let mut empty = Sequence::new(file_label(&path));
            empty.level = level;
            empty.fps = fps;
            if let Ok(bytes) = engine_fs::virtual_fs::read_file(&on_disk(&sub.path)?) {
                if let Ok(current) = Sequence::from_json(&bytes) {
                    empty.duration = current.duration;
                }
            }
            empty.to_json()?
        }
    };
    engine_fs::virtual_fs::save_file(&on_disk(&path)?, json.as_bytes())
        .map_err(|e| format!("{e:#}"))?;
    Ok(path)
}
