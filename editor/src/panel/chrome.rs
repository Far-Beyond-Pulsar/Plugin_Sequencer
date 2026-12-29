//! Around the timeline: the transport bar, the program monitor, the camera
//! bank, the details of the selection and the status line.

use gpui::prelude::*;
use gpui::*;
use sequencer_format::{Id, Interp, Sequence, TrackData};
use ui::button::{Button, ButtonVariants as _};
use ui::popup_menu::PopupMenuExt as _;
use ui::PixelsExt as _;
use ui::{h_flex, v_flex, ActiveTheme, Disableable as _, IconName, Selectable as _, Sizable as _};

use super::{binding_color, dock, SequencerEditor, SECOND};
use crate::level;

const TILE_WIDTH: f32 = 148.0;

type Flag = (&'static str, bool, fn(&mut Sequence));

fn heading(text: &'static str, note: String, cx: &App) -> Div {
    h_flex()
        .h(px(28.))
        .w_full()
        .flex_shrink_0()
        .px_2()
        .gap_2()
        .items_center()
        .bg(cx.theme().secondary)
        .border_b_1()
        .border_color(cx.theme().border)
        .text_xs()
        .child(div().font_weight(FontWeight::SEMIBOLD).child(text))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(cx.theme().muted_foreground)
                .child(note),
        )
}

fn divider(cx: &App) -> Div {
    div().w(px(1.)).h(px(18.)).mx_1().bg(cx.theme().border)
}

impl SequencerEditor {
    pub(super) fn command(
        &self,
        button: Button,
        tooltip: &'static str,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Button {
        button
            .tooltip(tooltip)
            .ghost()
            .small()
            .on_click(cx.listener(move |this, _, window, cx| {
                on_click(this, cx);
                window.focus(&this.focus_handle, cx);
                cx.notify();
            }))
    }

    /// The level the sequence belongs to: a picker while it is empty.
    fn level_button(&mut self, cx: &mut Context<Self>) -> Button {
        let level = self.model.sequence.level.clone();
        let locked = self.model.sequence.level_locked();
        let name = level.as_deref().map_or_else(
            || "Pick level".to_owned(),
            |path| {
                path.rsplit('/')
                    .next()
                    .unwrap_or(path)
                    .trim_end_matches(".level")
                    .to_owned()
            },
        );
        Button::new("seq-level")
            .label(name)
            .when(!locked, |b| b.dropdown_caret(true))
            .tooltip(if locked {
                "The sequence has content, so its level is fixed. Click to open it."
            } else {
                "The level this sequence is for. Fixed once it has content."
            })
            .ghost()
            .small()
            .on_click(cx.listener(move |this, _, window, cx| {
                if locked {
                    this.open_level(window, cx);
                } else {
                    this.toggle_picker(window, cx);
                }
                cx.notify();
            }))
    }

    /// A bar saying the sequence's level is not the one open.
    pub(super) fn level_notice(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        let level = self.model.sequence.level.clone()?;
        if level::scene(Some(&level)).is_some() {
            return None;
        }
        let theme = cx.theme().clone();
        Some(
            h_flex()
                .w_full()
                .px_2()
                .py_1()
                .gap_2()
                .flex_shrink_0()
                .items_center()
                .text_xs()
                .bg(theme.warning.opacity(0.15))
                .border_b_1()
                .border_color(theme.border)
                .child(format!("{level} is not open for editing."))
                .child(
                    Button::new("seq-open-level")
                        .label("Open level")
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_level(window, cx);
                        })),
                ),
        )
    }

    /// Which panels to show.
    fn view_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        Button::new("seq-view")
            .icon(IconName::MediaVideo)
            .label("View")
            .tooltip("Show a closed panel, or put the layout back")
            .ghost()
            .small()
            .dropdown_caret(true)
            .popup_menu(move |mut menu, _, _| {
                for kind in dock::Kind::ALL {
                    let entity = entity.clone();
                    menu =
                        menu.menu_handler(format!("Show {}", kind.title()), move |window, cx| {
                            entity.update(cx, |this, cx| {
                                this.show_panel(kind, window, cx);
                                cx.notify();
                            });
                        });
                }
                let entity = entity.clone();
                menu.menu_handler("Reset layout", move |_, cx| {
                    entity.update(cx, |this, cx| {
                        this.reset_layout(cx);
                        cx.notify();
                    });
                })
            })
    }

    pub(super) fn toolbar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let icon = |id: &'static str, icon: IconName| Button::new(id).icon(icon);
        let text = |id: &'static str, label: &'static str| Button::new(id).label(label);
        let timecode = self.model.sequence.timecode(self.model.time);
        let rate = format!(
            "/ {}  {}fps",
            self.model.sequence.timecode(self.model.sequence.duration),
            self.model.sequence.fps
        );
        let speed = format!("{}×", self.model.speed);
        let settings = self.model.sequence.settings.clone();
        let entity = cx.entity();
        let playback = Button::new("seq-settings")
            .label("Playback")
            .tooltip("How the game plays this sequence")
            .ghost()
            .small()
            .dropdown_caret(true)
            .popup_menu(move |mut menu, _, _| {
                let flags: [Flag; 5] = [
                    ("Layered (does not interrupt)", settings.layered, |s| {
                        s.settings.layered ^= true
                    }),
                    ("Can be interrupted", settings.interruptible, |s| {
                        s.settings.interruptible ^= true
                    }),
                    ("Can be skipped", settings.skippable, |s| {
                        s.settings.skippable ^= true
                    }),
                    ("Loop", settings.looping, |s| s.settings.looping ^= true),
                    ("Restore values at the end", settings.restore_at_end, |s| {
                        s.settings.restore_at_end ^= true
                    }),
                ];
                for (label, on, flip) in flags {
                    let entity = entity.clone();
                    let label = format!("{} {label}", if on { "✓" } else { "  " });
                    menu = menu.menu_handler(label, move |_, cx| {
                        entity.update(cx, |this, cx| {
                            this.model.edit(flip);
                            cx.notify();
                        });
                    });
                }
                super::world::staging_items(menu, &entity, &settings)
            });
        let play = if self.model.playing {
            IconName::Pause
        } else {
            IconName::Play
        };
        h_flex()
            .w_full()
            .h(px(38.))
            .px_2()
            .gap(px(2.))
            .items_center()
            .flex_shrink_0()
            .overflow_hidden()
            .border_b_1()
            .border_color(theme.border)
            .child(self.level_button(cx))
            .child(divider(cx))
            .child(self.command(
                icon("seq-start", IconName::SkipPrev),
                "Start (Home)",
                cx,
                |t, _| t.model.seek(0),
            ))
            .child(self.command(
                icon("seq-prev-cut", IconName::FastArrowLeft),
                "Previous cut (↑)",
                cx,
                |t, _| t.jump_cut(false),
            ))
            .child(self.command(
                icon("seq-back", IconName::NavArrowLeft),
                "Back a frame (←)",
                cx,
                |t, _| t.model.step(-1),
            ))
            .child(
                self.command(
                    icon("seq-play", play),
                    "Play or pause (Space)",
                    cx,
                    |t, _| t.toggle_play(),
                )
                .primary(),
            )
            .child(self.command(
                icon("seq-next", IconName::NavArrowRight),
                "Forward a frame (→)",
                cx,
                |t, _| t.model.step(1),
            ))
            .child(self.command(
                icon("seq-next-cut", IconName::FastArrowRight),
                "Next cut (↓)",
                cx,
                |t, _| t.jump_cut(true),
            ))
            .child(self.command(
                icon("seq-end", IconName::SkipNext),
                "End (End)",
                cx,
                |t, _| t.model.seek(t.model.sequence.duration),
            ))
            .child(
                self.command(
                    icon("seq-loop", IconName::Repeat),
                    "Loop playback here",
                    cx,
                    |t, _| t.model.looping ^= true,
                )
                .selected(self.model.looping),
            )
            .child(self.command(
                Button::new("seq-speed").label(speed),
                "Playback speed",
                cx,
                |t, _| {
                    t.model.speed = match t.model.speed {
                        s if s < 0.5 => 0.5,
                        s if s < 1.0 => 1.0,
                        s if s < 2.0 => 2.0,
                        _ => 0.25,
                    }
                },
            ))
            .child(divider(cx))
            .child(
                div()
                    .h(px(28.))
                    .px_3()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .rounded(px(6.))
                    .bg(theme.secondary)
                    .border_1()
                    .border_color(theme.border)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_base()
                    .child(timecode),
            )
            .child(
                div()
                    .mx_1()
                    .text_xs()
                    .whitespace_nowrap()
                    .text_color(theme.muted_foreground)
                    .child(rate),
            )
            .child(self.command(
                text("seq-shorter", "−1s"),
                "Shorten the sequence",
                cx,
                |t, _| t.resize(-SECOND),
            ))
            .child(self.command(
                text("seq-longer", "+1s"),
                "Lengthen the sequence",
                cx,
                |t, _| t.resize(SECOND),
            ))
            .child(divider(cx))
            .child(
                self.command(
                    icon("seq-snap", IconName::Magnet),
                    "Snap to frames (N)",
                    cx,
                    |t, _| t.model.snap ^= true,
                )
                .selected(self.model.snap),
            )
            .child(self.command(
                icon("seq-marker", IconName::TriangleFlag),
                "Add a marker (M)",
                cx,
                |t, _| t.add_marker(),
            ))
            .child(self.command(
                icon("seq-split", IconName::Cut),
                "Split the cut at the playhead (S)",
                cx,
                |t, _| t.split_shot(),
            ))
            .child(divider(cx))
            .child(
                self.command(
                    icon("seq-undo", IconName::Undo),
                    "Undo (Ctrl+Z)",
                    cx,
                    |t, _| {
                        t.end_drag();
                        t.model.undo()
                    },
                )
                .disabled(!self.model.can_undo()),
            )
            .child(
                self.command(
                    icon("seq-redo", IconName::Redo),
                    "Redo (Ctrl+Y)",
                    cx,
                    |t, _| {
                        t.end_drag();
                        t.model.redo()
                    },
                )
                .disabled(!self.model.can_redo()),
            )
            .child(div().flex_1())
            .child(
                self.command(
                    text("seq-preview", "Preview"),
                    "Pose the open level at the playhead (the level keeps its own values)",
                    cx,
                    |t, _| t.model.set_previewing(!t.model.previewing),
                )
                .selected(self.model.previewing),
            )
            .child(
                self.command(
                    text("seq-look", "Look through cuts"),
                    "Show each cut's camera in the level viewport",
                    cx,
                    |t, _| t.model.set_looking(!t.model.looking),
                )
                .selected(self.model.looking),
            )
            .child(playback)
            .child(self.record_buttons(cx))
            .child(self.view_menu(cx))
            .child(
                Button::new("seq-object")
                    .icon(IconName::Plus)
                    .label("Object")
                    .tooltip("Add an object of the level")
                    .ghost()
                    .small()
                    .dropdown_caret(true)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_object_menu(window, cx);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("seq-sub")
                    .icon(IconName::Plus)
                    .label("Sub-sequence")
                    .tooltip("Play another sequence file from the playhead")
                    .ghost()
                    .small()
                    .dropdown_caret(true)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_sub_picker(window, cx);
                        cx.notify();
                    })),
            )
            .child(self.command(
                icon("seq-save", IconName::FloppyDisk),
                "Save (Ctrl+S)",
                cx,
                Self::save,
            ))
    }

    pub(super) fn program_monitor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let scene = self.model.scene();
        let refresh = super::refresh_millihertz(window, cx);
        let surface = scene
            .as_ref()
            .and_then(|scene| self.monitors.program(scene, window, refresh));
        let live = self.program_camera();
        let live_name = live
            .and_then(|id| self.model.shown().binding(id))
            .map_or_else(String::new, |b| b.name.clone());
        let picture = match (surface, live) {
            (Some((surface, frames)), Some(_)) => {
                self.present_frames(frames, window, cx);
                wgpu_surface(surface)
                    .absolute()
                    .inset_0()
                    .into_any_element()
            }
            _ => div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if scene.is_none() {
                    "No level being edited"
                } else {
                    "Add a camera object, then cut to it"
                })
                .into_any_element(),
        };
        let timecode = self.model.sequence.timecode(self.model.time);
        // The largest 16:9 picture that fits the panel.
        let room = self.program_room.get();
        let width = room.width.as_f32().min(room.height.as_f32() * 16.0 / 9.0);
        let measured = self.program_room.clone();
        let entity = cx.entity();
        let measure = canvas(
            move |bounds, _, cx| {
                if measured.replace(bounds.size) != bounds.size {
                    entity.update(cx, |_, cx| cx.notify());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        v_flex()
            .size_full()
            .child(heading("On air", live_name, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .child(measure)
                    .child(
                        div()
                            .relative()
                            .flex_shrink_0()
                            .w(px(width))
                            .h(px(width * 9.0 / 16.0))
                            .bg(black())
                            .child(picture)
                            .child(
                                div()
                                    .absolute()
                                    .right(px(8.))
                                    .bottom(px(4.))
                                    .text_xs()
                                    .text_color(white())
                                    .child(timecode),
                            ),
                    ),
            )
    }

    pub(super) fn camera_bank(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let live = self.program_camera();
        // The camera on air shows the monitor's own surface, so it moves
        // with it and costs no drawing.
        let refresh = super::refresh_millihertz(window, cx);
        let on_monitor = self
            .model
            .scene()
            .as_ref()
            .and_then(|scene| self.monitors.program(scene, window, refresh));
        // The program panel may be closed: the tile needs the frames too.
        if let Some((_, frames)) = &on_monitor {
            self.present_frames(frames.clone(), window, cx);
        }
        let cameras = self.camera_bindings();
        let mut tiles = h_flex().flex_wrap().gap_2().p_2().content_start();
        for (index, camera) in cameras.iter().copied().enumerate() {
            let name = self
                .model
                .sequence
                .binding(camera)
                .map_or_else(String::new, |b| b.name.clone());
            let on_air = live == Some(camera);
            let still = self.monitors.tile(camera);
            tiles = tiles.child(
                div()
                    .id(("seq-tile", camera as usize))
                    .relative()
                    .w(px(TILE_WIDTH))
                    .h(px(TILE_WIDTH * 9.0 / 16.0))
                    .overflow_hidden()
                    .bg(black())
                    .border_2()
                    .border_color(if on_air { theme.danger } else { theme.border })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let t = this.model.time;
                        this.model.edit(|s| s.punch_camera(t, camera));
                        cx.notify();
                    }))
                    .map(|d| match (&on_monitor, still) {
                        (Some((surface, _)), _) if on_air => {
                            d.child(wgpu_surface(surface.clone()).mirror().size_full())
                        }
                        (_, Some(image)) => d.child(img(ImageSource::Render(image)).size_full()),
                        _ => d,
                    })
                    .child(
                        div()
                            .absolute()
                            .left(px(3.))
                            .top(px(3.))
                            .px_1()
                            .rounded(px(3.))
                            .bg(binding_color(&self.model.sequence, camera))
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(black())
                            .child(format!("{}", index + 1)),
                    )
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .px_1()
                            .bg(black().opacity(0.6))
                            .text_xs()
                            .truncate()
                            .text_color(white())
                            .child(name),
                    ),
            );
        }
        v_flex()
            .size_full()
            .child(heading("Cameras", "click or press 1-9 to cut".into(), cx))
            .child(
                div()
                    .id("seq-bank")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(tiles)
                    .when(cameras.is_empty(), |d| {
                        d.p_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("No cameras in the sequence yet")
                    }),
            )
    }

    /// What is selected, and what can be done with it.
    pub(super) fn details(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let sequence = &self.model.sequence;
        let selected = self.model.selection.clone();
        let muted = theme.muted_foreground;
        let mut body = v_flex()
            .id("seq-details-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .gap_1()
            .text_xs();
        let delete = |label: &'static str| Button::new("seq-delete").label(label);
        // The one cut selected, with nothing else.
        let only_shot = (selected.sections.len() == 1
            && selected.keys.is_empty()
            && selected.tracks.is_empty()
            && selected.bindings.is_empty()
            && selected.folders.is_empty())
        .then(|| {
            sequence
                .shots
                .iter()
                .position(|s| selected.sections.contains(&s.id))
        })
        .flatten();

        let only_sub = (selected.sections.len() == 1
            && selected.keys.is_empty()
            && selected.tracks.is_empty()
            && selected.bindings.is_empty()
            && selected.folders.is_empty())
        .then(|| selected.sections.first().copied())
        .flatten()
        .filter(|id| sequence.subsequence(*id).is_some());

        let only_binding = (selected.bindings.len() == 1
            && selected.keys.is_empty()
            && selected.tracks.is_empty()
            && selected.sections.is_empty()
            && selected.folders.is_empty())
        .then(|| selected.bindings.first().copied())
        .flatten()
        .filter(|id| sequence.binding(*id).is_some());

        // One clip, subtitle or marker, with nothing else.
        let only_item = (selected.sections.len() == 1
            && selected.keys.is_empty()
            && selected.tracks.is_empty()
            && selected.bindings.is_empty()
            && selected.folders.is_empty())
        .then(|| selected.sections.first().copied())
        .flatten()
        .filter(|id| sequence.is_span(*id) || sequence.marker(*id).is_some());

        if let Some(id) = only_item {
            body = body.children(self.span_details(id, cx).unwrap_or_default());
        } else if let Some(id) = only_binding {
            body = self.binding_details(body, id, cx);
        } else if let Some(id) = only_sub {
            body = self.sub_details(body, id, cx);
        } else if let Some(index) = only_shot {
            let shot = sequence.shots[index].clone();
            let start = sequence.timecode(shot.start);
            let frames = (sequence.shot_end(index) - shot.start) / sequence.ticks_per_frame();
            body = body
                .child(format!("Camera cut › SH{:03}", (index + 1) * 10))
                .child(div().text_color(muted).child(format!("Starts {start}")))
                .child(div().text_color(muted).child(format!("{frames} frames")));
            for camera in self.camera_bindings() {
                let name = self
                    .model
                    .sequence
                    .binding(camera)
                    .map_or_else(String::new, |b| b.name.clone());
                body = body.child(
                    Button::new(("seq-shot-camera", camera as usize))
                        .label(name)
                        .ghost()
                        .xsmall()
                        .selected(camera == shot.camera)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_shot_camera(index, camera);
                            cx.notify();
                        })),
                );
            }
            body = body.child(self.command(delete("Delete cut"), "Delete", cx, |t, _| {
                t.delete_selection()
            }));
        } else if !selected.is_empty() {
            let count = |n: usize, one: &str| {
                (n > 0).then(|| format!("{n} {one}{}", if n == 1 { "" } else { "s" }))
            };
            let is_event = sequence.tracks.iter().any(|t| {
                matches!(&t.data, TrackData::Events(e)
                    if e.iter().any(|e| selected.keys.contains(&e.id)))
            });
            let one = selected
                .keys
                .first()
                .filter(|_| selected.keys.len() == 1)
                .and_then(|key| key_summary(sequence, *key));
            match one {
                Some((path, value)) => {
                    body = body.child(div().text_color(muted).child(path)).child(value);
                }
                None => body = body.children(count(selected.keys.len(), "key")),
            }
            body = body
                .children(count(selected.sections.len(), "cut"))
                .children(count(selected.tracks.len(), "track"))
                .children(count(selected.bindings.len(), "object"))
                .children(count(selected.folders.len(), "folder"));
            if !selected.keys.is_empty() {
                let mut shapes = h_flex().gap_1();
                for (id, label, interp) in [
                    ("seq-auto", "Auto", Interp::Auto),
                    ("seq-ease", "Ease", Interp::Ease),
                    ("seq-linear", "Linear", Interp::Linear),
                    ("seq-step", "Constant", Interp::Step),
                    ("seq-user", "User", Interp::User),
                    ("seq-break", "Break", Interp::Break),
                ] {
                    shapes = shapes.child(self.command(
                        Button::new(id).label(label),
                        "Shape after the key",
                        cx,
                        move |t, _| t.set_interp(interp),
                    ));
                }
                body = body.child(shapes);
            }
            if is_event {
                body = body.child(self.command(
                    Button::new("seq-required").label("Required"),
                    "Fire even when the sequence is skipped or interrupted",
                    cx,
                    |t, _| t.toggle_required(),
                ));
            }
            body = body
                .child(self.command(delete("Delete"), "Delete", cx, |t, _| t.delete_selection()));
        } else {
            body = body.text_color(muted).children(
                [
                    "Select keys, cuts, tracks or objects.",
                    "Space  play",
                    "1-9  cut to camera",
                    "↑ ↓  previous / next cut",
                    "Ctrl+C X V  copy, cut, paste",
                    "Drag a bar beside keys to retime",
                    "Ctrl+G  new folder    F2  rename",
                    "Ctrl+D  duplicate, Alt-drag copies",
                    "S  split cut    M  marker",
                    "C  curves    N  snap    F  fit",
                    "Wheel zooms, Ctrl+wheel pans,",
                    "Shift+wheel scrolls tracks.",
                ]
                .map(|line| div().child(line)),
            );
        }

        v_flex().size_full().child(body)
    }

    pub(super) fn status_bar(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let sequence = &self.model.sequence;
        h_flex()
            .w_full()
            .h(px(22.))
            .px_2()
            .gap_3()
            .items_center()
            .flex_shrink_0()
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child("Space play · 1-9 cut to camera · wheel zoom")
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme.foreground)
                    .child(self.model.status.clone()),
            )
            .child(format!("{} keys selected", self.model.selection.keys.len()))
            .child(format!("{} shots", sequence.shots.len()))
            .child(format!("{} fps", sequence.fps))
    }
}

/// Where the key `id` is, and what it holds.
fn key_summary(sequence: &Sequence, id: Id) -> Option<(String, String)> {
    sequence.tracks.iter().find_map(|track| {
        let object = sequence.binding(track.binding).map_or_else(
            || {
                if track.binding == sequencer_format::WORLD_BINDING {
                    sequencer_format::WORLD
                } else {
                    "?"
                }
            },
            |b| b.name.as_str(),
        );
        match &track.data {
            TrackData::Property {
                component,
                property,
                keys,
            } => keys.iter().find(|k| k.id == id).map(|key| {
                (
                    format!("{object} › {component} › {property}"),
                    format!("{}  {:?}", sequence.timecode(key.t), key.value),
                )
            }),
            TrackData::Events(events) => events.iter().find(|e| e.id == id).map(|event| {
                (
                    format!("{object} › {}::{}", event.component, event.method),
                    format!(
                        "{}{}",
                        sequence.timecode(event.t),
                        if event.required { "  required" } else { "" }
                    ),
                )
            }),
            TrackData::Clips { .. } | TrackData::Subtitles(_) => None,
        }
    })
}
