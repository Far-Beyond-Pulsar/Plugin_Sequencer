//! The Render Queue panel: the movies of the queue file beside the sequence
//! (`<name>.renderqueue`), how each is rendered, and the render in progress.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::*;
use parking_lot::Mutex;
use sequencer_format::{Quality, RenderEntry, RenderQueue, QUEUE_EXTENSION};
use ui::button::{Button, ButtonVariants as _};
use ui::{h_flex, v_flex, ActiveTheme, Disableable as _, Selectable as _};
use ui_common::in_task::InTask as _;

use super::{task, SequencerEditor};
use crate::render;

const SIZES: [(u32, u32); 4] = [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)];
/// Frame rates the button goes through; 0 is the sequence's.
const RATES: [u32; 4] = [0, 24, 30, 60];
const SAMPLES: [u32; 5] = [1, 4, 8, 16, 32];

/// What the file held, once read.
#[derive(Default)]
enum Loaded {
    #[default]
    No,
    Reading,
    Queue(RenderQueue),
    /// Why it cannot be read; it is then left alone.
    Unreadable(String),
}

#[derive(Default)]
pub(super) struct RenderState {
    loaded: Loaded,
    /// The revision of the render status drawn.
    seen: u64,
    /// The write wanted last: an older one that runs later is dropped.
    latest: Arc<Mutex<u64>>,
}

fn next<T: std::marker::Copy + PartialEq>(all: &[T], now: T) -> T {
    let at = all.iter().position(|&v| v == now);
    all[at.map_or(0, |at| (at + 1) % all.len())]
}

/// `path` as the project names it.
fn project_relative(path: &std::path::Path, root: &str) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

impl SequencerEditor {
    fn queue_path(&self) -> PathBuf {
        self.model.path.with_extension(QUEUE_EXTENSION)
    }

    /// Read the queue the first time it is wanted, and redraw when the render
    /// moves on. Called by the editor's clock.
    pub(super) fn tick_render(&mut self, cx: &mut Context<Self>) {
        let revision = render::RENDERS.revision();
        if std::mem::replace(&mut self.render.seen, revision) != revision {
            cx.notify();
        }
        if !matches!(self.render.loaded, Loaded::No) {
            return;
        }
        self.render.loaded = Loaded::Reading;
        let path = self.queue_path();
        cx.in_task(
            task("Open render queue"),
            move |_| match engine_fs::virtual_fs::exists(&path) {
                Ok(false) => Ok(RenderQueue::default()),
                _ => engine_fs::virtual_fs::read_file(&path)
                    .map_err(|e| format!("{e:#}"))
                    .and_then(|bytes| RenderQueue::from_json(&bytes)),
            },
            |editor: &mut Self, read, cx| {
                editor.render.loaded = match read {
                    Ok(queue) => Loaded::Queue(queue),
                    Err(error) => Loaded::Unreadable(error),
                };
                cx.notify();
            },
        )
        .detach();
    }

    pub(super) fn queue(&self) -> Result<&RenderQueue, String> {
        match &self.render.loaded {
            Loaded::Queue(queue) => Ok(queue),
            Loaded::No | Loaded::Reading => Err("the render queue is still being read".into()),
            Loaded::Unreadable(error) => Err(format!(
                "{} cannot be read: {error}",
                self.queue_path().display()
            )),
        }
    }

    /// Change the queue and write it.
    pub(super) fn edit_queue<R>(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut RenderQueue) -> Result<R, String>,
    ) -> Result<R, String> {
        self.queue()?;
        let Loaded::Queue(queue) = &mut self.render.loaded else {
            unreachable!("checked above");
        };
        let before = queue.clone();
        let made = edit(queue)?;
        if *queue == before {
            return Ok(made);
        }
        let json = queue.to_json()?;
        let path = self.queue_path();
        let latest = self.render.latest.clone();
        let wanted = {
            let mut latest = latest.lock();
            *latest += 1;
            *latest
        };
        cx.in_task(
            task("Save render queue"),
            move |_| {
                let latest = latest.lock();
                if *latest != wanted {
                    return Ok(());
                }
                engine_fs::virtual_fs::write_file_atomically(&path, json.as_bytes())
                    .map_err(|e| format!("{e:#}"))
            },
            |editor: &mut Self, written, cx| {
                if let Err(error) = written {
                    editor.model.status = format!("The render queue was not saved: {error}");
                    cx.notify();
                }
            },
        )
        .detach();
        cx.notify();
        Ok(made)
    }

    /// Add this sequence to the queue.
    pub(super) fn queue_this(&mut self, cx: &mut Context<Self>) -> Result<usize, String> {
        let root = engine_state::get_project_path().ok_or("no project is open")?;
        let sequence = project_relative(&self.model.path, &root);
        self.edit_queue(cx, |queue| {
            let mut entry = RenderEntry::new(sequence);
            // A second entry of one sequence writes elsewhere.
            let taken = |output: &str| queue.entries.iter().any(|e| e.output == output);
            let base = entry.output.clone();
            let mut n = 2;
            while taken(&entry.output) {
                entry.output = format!("{base}_{n}");
                n += 1;
            }
            queue.entries.push(entry);
            Ok(queue.entries.len() - 1)
        })
    }

    /// Render the queue's enabled entries. A render reads files, so this
    /// sequence has to be saved.
    pub(super) fn start_render(&mut self) -> Result<usize, String> {
        let root = engine_state::get_project_path().ok_or("no project is open")?;
        let entries = self.queue()?.entries.clone();
        let this = project_relative(&self.model.path, &root);
        if self.model.dirty && entries.iter().any(|e| e.enabled && e.sequence == this) {
            return Err("save the sequence first: a render reads the file".into());
        }
        render::start(PathBuf::from(root), entries)
    }

    fn entry_change(
        &mut self,
        index: usize,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut RenderEntry),
    ) {
        let done = self.edit_queue(cx, |queue| {
            queue.entries.get_mut(index).map(change);
            Ok(())
        });
        if let Err(error) = done {
            self.model.status = error;
        }
    }

    fn entry_button(
        &self,
        id: &'static str,
        index: usize,
        label: String,
        tooltip: &'static str,
        cx: &mut Context<Self>,
        change: fn(&mut RenderEntry),
    ) -> Button {
        self.command(
            Button::new((id, index)).label(label),
            tooltip,
            cx,
            move |this, cx| this.entry_change(index, cx, change),
        )
    }

    fn entry_row(&self, index: usize, entry: &RenderEntry, cx: &mut Context<Self>) -> Div {
        let toggle = |on: bool, button: Button| button.selected(on);
        v_flex()
            .w_full()
            .p_1()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(toggle(
                        entry.enabled,
                        self.entry_button(
                            "seq-render-on",
                            index,
                            if entry.enabled { "On" } else { "Off" }.into(),
                            "Render this entry",
                            cx,
                            |e| e.enabled = !e.enabled,
                        ),
                    ))
                    .child(div().text_sm().child(entry.name()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("to {}", entry.output)),
                    )
                    .child(self.command(
                        Button::new(("seq-render-remove", index)).label("Remove"),
                        "Take it out of the queue",
                        cx,
                        move |this, cx| {
                            let removed = this.edit_queue(cx, |queue| {
                                if index < queue.entries.len() {
                                    queue.entries.remove(index);
                                }
                                Ok(())
                            });
                            if let Err(error) = removed {
                                this.model.status = error;
                            }
                        },
                    )),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_1()
                    .child(self.entry_button(
                        "seq-render-quality",
                        index,
                        entry.quality.label().into(),
                        "Draft, final or path traced (sets size and samples)",
                        cx,
                        |e| e.set_quality(next(&Quality::ALL, e.quality)),
                    ))
                    .child(self.entry_button(
                        "seq-render-size",
                        index,
                        format!("{}x{}", entry.width, entry.height),
                        "Picture size",
                        cx,
                        |e| (e.width, e.height) = next(&SIZES, (e.width, e.height)),
                    ))
                    .child(self.entry_button(
                        "seq-render-fps",
                        index,
                        match entry.fps {
                            0 => "Sequence fps".into(),
                            fps => format!("{fps} fps"),
                        },
                        "Frames a second",
                        cx,
                        |e| e.fps = next(&RATES, e.fps),
                    ))
                    .child(self.entry_button(
                        "seq-render-samples",
                        index,
                        format!("{} samples", entry.samples),
                        "Moments a frame (motion blur, anti-aliasing)",
                        cx,
                        |e| e.samples = next(&SAMPLES, e.samples),
                    ))
                    .child(toggle(
                        entry.audio,
                        self.entry_button(
                            "seq-render-audio",
                            index,
                            "WAV".into(),
                            "Also write the sound",
                            cx,
                            |e| e.audio = !e.audio,
                        ),
                    ))
                    .child(toggle(
                        entry.video,
                        self.entry_button(
                            "seq-render-video",
                            index,
                            "MP4".into(),
                            "Also encode a video (needs ffmpeg)",
                            cx,
                            |e| e.video = !e.video,
                        ),
                    ))
                    .child(toggle(
                        entry.exr,
                        self.entry_button(
                            "seq-render-exr",
                            index,
                            "EXR".into(),
                            "Also write linear EXR frames",
                            cx,
                            |e| e.exr = !e.exr,
                        ),
                    ))
                    .child(toggle(
                        entry.overwrite,
                        self.entry_button(
                            "seq-render-overwrite",
                            index,
                            "Overwrite".into(),
                            "Render finished frames again",
                            cx,
                            |e| e.overwrite = !e.overwrite,
                        ),
                    )),
            )
    }

    pub(super) fn render_queue(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let status = render::RENDERS.status();
        let (rows, problem) = match self.queue() {
            Ok(queue) => {
                let entries = queue.entries.clone();
                let rows: Vec<Div> = entries
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| self.entry_row(index, entry, cx))
                    .collect();
                (rows, None)
            }
            Err(error) => (Vec::new(), Some(error)),
        };
        let said = if status.line.is_empty() {
            String::new()
        } else if status.running {
            format!(
                "{:.0}% ({} of {}) {}",
                status.progress * 100.0,
                status.entry.max(1),
                status.entries,
                status.line
            )
        } else {
            status.error.clone().unwrap_or(status.line.clone())
        };
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .p_1()
                    .gap_1()
                    .items_center()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(self.command(
                        Button::new("seq-render-add").label("Add this sequence"),
                        "Add the open sequence to the queue",
                        cx,
                        |this, cx| {
                            if let Err(error) = this.queue_this(cx) {
                                this.model.status = error;
                            }
                        },
                    ))
                    .child(
                        self.command(
                            Button::new("seq-render-start").label("Render").primary(),
                            "Render the enabled entries",
                            cx,
                            |this, _| {
                                if let Err(error) = this.start_render() {
                                    this.model.status = error;
                                }
                            },
                        )
                        .disabled(status.running || rows.is_empty()),
                    )
                    .child(
                        self.command(
                            Button::new("seq-render-cancel").label("Cancel"),
                            "Stop the render; finished frames are kept",
                            cx,
                            |_, _| {
                                render::RENDERS.cancel();
                            },
                        )
                        .disabled(!status.running),
                    ),
            )
            .child(
                v_flex()
                    .id("seq-render-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(
                div()
                    .p_1()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(problem.unwrap_or(said)),
            )
    }
}
