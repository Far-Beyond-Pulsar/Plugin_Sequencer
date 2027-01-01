//! The track list beside the lanes, scrolled with them.

use rust_i18n::t;
use std::collections::BTreeSet;

use gpui::prelude::*;
use gpui::*;
use sequencer_format::{Id, Onto, Sequence, TrackData, Value, FOLDER_COLORS};
use ui::button::{Button, ButtonVariants as _};
use ui::context_menu::ContextMenuExt as _;
use ui::input::{InputEvent, InputState, TextInput};
use ui::popup_menu::{PopupMenu, PopupMenuExt as _};
use ui::PixelsExt as _;
use ui::{h_flex, v_flex, ActiveTheme, IconName, Selectable as _, Sizable as _};

use super::subsequences::{file_label, take_items};
use super::{binding_color, Drag, SequencerEditor};
use crate::layout::{self, Row, CUTS_HEIGHT, NAV_HEIGHT, RULER_HEIGHT, STRIP_HEIGHT};
use crate::level;
use crate::selection::{Kind, Selection};

impl SequencerEditor {
    /// A row's name, which selects what the row is of.
    fn row_name(
        &self,
        id: impl Into<ElementId>,
        kind: Kind,
        target: Id,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .flex_1()
            .min_w_0()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    let extend = event.modifiers.shift;
                    this.model.select(|s| s.pick(kind, &[target], extend));
                    if kind == Kind::Section {
                        cx.notify();
                        return;
                    }
                    let selection = &this.model.selection;
                    this.drag = Some(Drag::Rows {
                        ids: selection
                            .bindings
                            .iter()
                            .chain(&selection.tracks)
                            .chain(&selection.folders)
                            .copied()
                            .collect(),
                        copy: event.modifiers.alt,
                    });
                    cx.notify();
                }),
            )
    }

    /// Dropping dragged rows on a row: into its folder, or with Alt, copies
    /// of the tracks onto its object. `None` is the space above the rows,
    /// which takes them out of every folder.
    fn drop_rows(&mut self, onto: Option<Row>) {
        let Some(Drag::Rows { ids, copy }) = &self.drag else {
            return;
        };
        let (ids, copy) = (ids.clone(), *copy);
        // A click: dropped on itself.
        if let Some(Row::Sub(id) | Row::Folder(id) | Row::Object(id) | Row::Track(id)) = onto {
            if ids.contains(&id) {
                return;
            }
        }
        self.drag = None;
        let sequence = &self.model.sequence;
        let folder = match onto {
            Some(Row::Folder(id)) => Some(id),
            Some(Row::Object(id)) => sequence.binding(id).and_then(|b| b.folder),
            Some(Row::Track(id)) => sequence.track(id).and_then(|t| t.folder),
            Some(Row::Sub(_)) | None => None,
        };
        let binding = match onto {
            Some(Row::Object(id)) => Some(id),
            Some(Row::Track(id)) => sequence.track(id).map(|t| t.binding),
            Some(Row::Folder(id)) => sequence.folder(id).and_then(|f| f.binding),
            Some(Row::Sub(_)) | None => None,
        };
        if copy {
            if let Some(binding) = binding {
                self.copy_tracks_onto(&ids, binding);
            }
            return;
        }
        // Tracks dropped on their object's own row leave their folder; an
        // object dropped on another takes its place beside it.
        self.model.edit(|s| {
            let (tracks, others): (Vec<Id>, Vec<Id>) =
                ids.iter().partition(|id| s.track(**id).is_some());
            let tracks_to = match onto {
                Some(Row::Object(_)) => None,
                _ => folder,
            };
            s.move_to_folder(&tracks.into_iter().collect(), tracks_to);
            s.move_to_folder(&others.into_iter().collect(), folder);
        });
    }

    fn copy_tracks_onto(&mut self, tracks: &BTreeSet<Id>, binding: Id) {
        let sequence = &self.model.sequence;
        let from_elsewhere = tracks
            .iter()
            .any(|id| sequence.track(*id).is_some_and(|t| t.binding != binding));
        if !from_elsewhere {
            return;
        }
        let none = BTreeSet::new();
        let mut picked = self.model.selection.picked();
        (picked.keys, picked.bindings, picked.shots) = (&none, &none, &none);
        picked.tracks = tracks;
        let Some(clip) = sequence.copy(picked) else {
            return;
        };
        let at = self.model.time;
        let target = [binding].into();
        self.model.edit_selecting(|s| {
            let made = s.paste(
                &clip,
                at,
                Onto {
                    tracks: &none,
                    bindings: &target,
                },
            );
            Some(Selection::of_pasted(made))
        });
    }

    /// Type a new name for the folder or object `id` in its row.
    pub(super) fn start_rename(&mut self, id: Id, window: &mut Window, cx: &mut Context<Self>) {
        let sequence = &self.model.sequence;
        let Some(name) = sequence
            .folder(id)
            .map(|f| f.name.clone())
            .or_else(|| sequence.binding(id).map(|b| b.name.clone()))
        else {
            return;
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let subscription = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                if let Some((id, input, _)) = this.rename.take() {
                    let name = input.read(cx).value().to_string();
                    this.rename_item(id, &name);
                    if matches!(event, InputEvent::PressEnter { .. }) {
                        window.focus(&this.focus_handle, cx);
                    }
                    cx.notify();
                }
            }
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.rename = Some((id, input, subscription));
    }

    /// Rename the folder or object `id` (ids are unique across both).
    pub(super) fn rename_item(&mut self, id: Id, name: &str) {
        self.model.edit(|s| {
            s.rename_folder(id, name);
            if s.binding(id).is_some() {
                s.rename_binding(id, name);
            }
        });
    }

    pub(super) fn toggle_mute(&mut self, track: Id) {
        self.model.edit(|s| {
            if let Some(t) = s.tracks.iter_mut().find(|t| t.id == track) {
                t.muted ^= true;
            }
        });
    }

    pub(super) fn toggle_lock(&mut self, track: Id) {
        self.model.edit(|s| {
            if let Some(t) = s.tracks.iter_mut().find(|t| t.id == track) {
                t.locked ^= true;
            }
        });
    }

    fn fold_button(&self, id: Id, cx: &mut Context<Self>) -> Button {
        let collapsed = self.rows.collapsed.contains(&id);
        Button::new(("seq-fold", id as usize))
            .icon(if collapsed {
                IconName::NavArrowRight
            } else {
                IconName::NavArrowDown
            })
            .tooltip(if collapsed {
                t!("Tracks.Unfold")
            } else {
                t!("Tracks.Fold")
            })
            .ghost()
            .xsmall()
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.rows.collapsed.remove(&id) {
                    this.rows.collapsed.insert(id);
                }
                cx.notify();
            }))
    }

    /// Show only what is soloed, in this editor.
    fn solo_button(&self, id: Id, cx: &mut Context<Self>) -> Button {
        Button::new(("seq-solo", id as usize))
            .label("S")
            .tooltip(t!("Tracks.SoloTip"))
            .ghost()
            .xsmall()
            .selected(self.model.solo.contains(&id))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.model.toggle_solo(id);
                cx.notify();
            }))
    }

    fn sub_row(
        &mut self,
        row: Stateful<Div>,
        id: Id,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let found = self.model.sequence.subsequence(id)?;
        let name = file_label(&found.path).to_owned();
        let takes = self.take_menu(id, cx);
        let label = self.row_name(("seq-sub-name", id as usize), Kind::Section, id, cx);
        let theme = cx.theme();
        let selected = self.model.selection.sections.contains(&id);
        Some(
            row.when(selected, |d| d.bg(theme.info.opacity(0.3)))
                .child(ui::Icon::new(IconName::MediaVideo).xsmall())
                .child(label.truncate().child(name))
                .child(takes),
        )
    }

    fn folder_row(
        &mut self,
        row: Stateful<Div>,
        folder: Id,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let found = self.model.sequence.folder(folder)?;
        let (name, color) = (found.name.clone(), found.color);
        let fold = self.fold_button(folder, cx);
        let solo = self.solo_button(folder, cx);
        let entity = cx.entity();
        let swatch = Button::new(("seq-folder-color", folder as usize))
            .icon(IconName::Folder)
            .text_color(rgb(color))
            .tooltip(t!("Tracks.FolderColour"))
            .ghost()
            .xsmall()
            .popup_menu(move |mut menu, _, _| {
                const NAMES: [&str; FOLDER_COLORS.len()] = [
                    "Grey", "Red", "Orange", "Yellow", "Green", "Cyan", "Blue", "Purple",
                ];
                for (label, color) in NAMES.into_iter().zip(FOLDER_COLORS) {
                    let entity = entity.clone();
                    menu = menu.menu_handler(label, move |_, cx| {
                        entity.update(cx, |this, cx| {
                            this.model.edit(|s| s.set_folder_color(folder, color));
                            cx.notify();
                        });
                    });
                }
                menu
            });
        let label = match &self.rename {
            Some((id, input, _)) if *id == folder => div()
                .flex_1()
                .min_w_0()
                .child(TextInput::new(input).xsmall())
                .into_any_element(),
            _ => self
                .row_name(
                    ("seq-folder-name", folder as usize),
                    Kind::Folder,
                    folder,
                    cx,
                )
                .truncate()
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        this.start_rename(folder, window, cx);
                        cx.notify();
                    }
                }))
                .child(name)
                .into_any_element(),
        };
        let theme = cx.theme();
        let selected = self.model.selection.folders.contains(&folder);
        Some(
            row.bg(if selected {
                theme.info.opacity(0.3)
            } else {
                Hsla::from(rgb(color)).opacity(0.14)
            })
            .font_weight(FontWeight::SEMIBOLD)
            .child(fold)
            .child(swatch)
            .child(label)
            .child(solo),
        )
    }

    fn search_box(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some((input, _)) = &self.search {
            return input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Tracks.Search")));
        let subscription = cx.subscribe_in(&input, window, |this, input, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.rows.filter = input.read(cx).value().to_string();
                this.scroll = 0.0;
                cx.notify();
            }
        });
        self.search = Some((input.clone(), subscription));
        input
    }

    /// One number per channel: drag it to set the value, keying it at the
    /// playhead.
    fn value_fields(&self, track: Id, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let mut fields = h_flex().gap_1().flex_shrink_0();
        let Some(value) = self.value_at_playhead(track) else {
            return fields.into_any_element();
        };
        if value.channels().is_empty() {
            let text = match &value {
                Value::Bool(b) => if *b { "On" } else { "Off" }.to_owned(),
                Value::Text(t) => t.clone(),
                _ => String::new(),
            };
            return fields
                .child(div().max_w(px(80.)).truncate().child(text))
                .into_any_element();
        }
        let channels = value.channels();
        let single = channels.len() == 1;
        for (channel, number) in channels.iter().enumerate() {
            let from = value.clone();
            let per_pixel = (number.abs() * 0.005).max(0.02);
            let color = match channel {
                _ if single => theme.foreground,
                0 => rgb(0xe4574f).into(),
                1 => rgb(0x57c267).into(),
                2 => rgb(0x5b8cf0).into(),
                _ => theme.foreground,
            };
            fields = fields.child(
                div()
                    .id(("seq-value", (track as usize) * 4 + channel))
                    .px_0p5()
                    .rounded(px(3.))
                    .text_color(color)
                    .cursor_ew_resize()
                    .hover(|d| d.bg(theme.border))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            this.model.playing = false;
                            this.model.begin();
                            this.drag = Some(Drag::Value {
                                track,
                                channel,
                                x: event.position.x.as_f32(),
                                from: from.clone(),
                                per_pixel,
                            });
                            cx.notify();
                        }),
                    )
                    .child(format!("{number:.1}")),
            );
        }
        fields.into_any_element()
    }

    fn object_row(
        &mut self,
        row: Stateful<Div>,
        binding: Id,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let found = self.model.sequence.binding(binding)?;
        let name = found.name.clone();
        let color = binding_color(&self.model.sequence, binding);
        let number = self.camera_bindings().iter().position(|c| *c == binding);
        let object = self.model.object_of(binding).map(str::to_owned);
        let wanted = self.model.sequence.level.clone();
        let entity = cx.entity();
        let fold = self.fold_button(binding, cx);
        let solo = self.solo_button(binding, cx);
        let add = Button::new(("seq-add", binding as usize))
            .icon(IconName::Plus)
            .tooltip(t!("Tracks.AddTrackTip"))
            .ghost()
            .xsmall()
            .popup_menu(move |mut menu, _, _| {
                let options = match (&object, level::scene(wanted.as_deref())) {
                    (Some(id), Some(scene)) => level::addable(&mut scene.write().world, id),
                    _ => Vec::new(),
                };
                if options.is_empty() {
                    return menu.label(t!("Tracks.NotInLevel"));
                }
                for option in options {
                    let entity = entity.clone();
                    menu = menu.menu_handler(option.label(), move |_, cx| {
                        let option = option.clone();
                        entity.update(cx, |this, cx| {
                            this.add_track(binding, option);
                            cx.notify();
                        });
                    });
                }
                menu.scrollable().max_h(px(360.))
            });
        let selected = self.model.selection.bindings.contains(&binding);
        let name = match &self.rename {
            Some((id, input, _)) if *id == binding => div()
                .flex_1()
                .min_w_0()
                .child(TextInput::new(input).xsmall())
                .into_any_element(),
            _ => self
                .row_name(
                    ("seq-object-name", binding as usize),
                    Kind::Binding,
                    binding,
                    cx,
                )
                .truncate()
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        this.start_rename(binding, window, cx);
                        cx.notify();
                    }
                }))
                .child(name)
                .into_any_element(),
        };
        let theme = cx.theme();
        Some(
            row.bg(if selected {
                theme.info.opacity(0.3)
            } else {
                theme.secondary
            })
            .font_weight(FontWeight::SEMIBOLD)
            .child(fold)
            .child(div().w(px(8.)).h(px(8.)).rounded(px(2.)).bg(color))
            .child(name)
            .when_some(number, |row, n| {
                row.child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{}", n + 1)),
                )
            })
            .child(solo)
            .child(add),
        )
    }

    fn track_row(
        &mut self,
        row: Stateful<Div>,
        track: Id,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let theme = cx.theme().clone();
        let found = self.model.sequence.track(track)?;
        let muted = found.muted;
        let locked = found.locked;
        let (name, component, keyable) = match &found.data {
            TrackData::Property {
                component,
                property,
                ..
            } => (property.clone(), component.clone(), true),
            TrackData::Events(events) => events.first().map_or_else(
                || ("Events".into(), String::new(), false),
                |e| (e.method.clone(), e.component.clone(), false),
            ),
            data @ (TrackData::Clips { .. } | TrackData::Subtitles(_)) => {
                (layout::track_name(data), String::new(), false)
            }
        };
        let add_line = matches!(found.data, TrackData::Subtitles(_)).then(|| {
            Button::new(("seq-add-line", index))
                .icon(IconName::Plus)
                .tooltip(t!("Tracks.AddSubtitle"))
                .ghost()
                .xsmall()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.add_line(track);
                    cx.notify();
                }))
        });
        let toggle = |id: &'static str,
                      label: &'static str,
                      tooltip: std::borrow::Cow<'static, str>,
                      on: bool| {
            Button::new((id, index))
                .label(label)
                .tooltip(tooltip)
                .ghost()
                .xsmall()
                .selected(on)
        };
        let mute = toggle("seq-mute", "M", t!("Tracks.Mute"), muted).on_click(cx.listener(
            move |this, _, _, cx| {
                this.toggle_mute(track);
                cx.notify();
            },
        ));
        let lock = toggle("seq-lock", "L", t!("Tracks.Lock"), locked).on_click(cx.listener(
            move |this, _, _, cx| {
                this.toggle_lock(track);
                cx.notify();
            },
        ));
        let curve = Button::new(("seq-curve", index))
            .icon(IconName::GraphUp)
            .tooltip(t!("Tracks.ShowCurve"))
            .ghost()
            .xsmall()
            .selected(self.rows.curves.contains(&track))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_curve(track);
                cx.notify();
            }));
        let remove = Button::new(("seq-remove", index))
            .icon(IconName::Close)
            .tooltip(t!("Tracks.RemoveTrack"))
            .ghost()
            .xsmall()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.model.edit(|s| s.remove_track(track));
                cx.notify();
            }));
        let key = toggle("seq-key", "◆", t!("Tracks.KeyCurrent"), false).on_click(cx.listener(
            move |this, _, _, cx| {
                this.key_from_level(track);
                cx.notify();
            },
        ));
        // A world track is named for what it does, not for a component.
        let (name, component) = match sequencer_format::WorldTrack::of(&name) {
            Some(kind) if component == sequencer_format::WORLD => {
                (kind.label().to_owned(), component)
            }
            _ => (name, component),
        };
        let values = self.value_fields(track, cx);
        let solo = self.solo_button(track, cx);
        let label = self.row_name(("seq-track-name", index), Kind::Track, track, cx);
        let selected = self.model.selection.tracks.contains(&track);
        Some(
            row.when(selected, |d| d.bg(theme.info.opacity(0.3)))
                .child(
                    label
                        .flex()
                        .gap_1()
                        .overflow_hidden()
                        .when(muted, |d| d.text_color(theme.muted_foreground))
                        .child(div().whitespace_nowrap().child(name))
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(theme.muted_foreground)
                                .child(component.replace("Component", "")),
                        ),
                )
                .when(keyable, |row| row.child(values).child(key).child(curve))
                .children(add_line)
                .child(mute)
                .child(solo)
                .child(lock)
                .child(remove),
        )
    }

    pub(super) fn side(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let search = self.search_box(window, cx);
        let header = |text: std::borrow::Cow<'static, str>,
                      note: std::borrow::Cow<'static, str>,
                      height: f32| {
            v_flex()
                .h(px(height))
                .px_2()
                .flex_shrink_0()
                .justify_center()
                .border_b_1()
                .border_color(theme.border)
                .text_xs()
                .child(gpui::SharedString::from(text))
                .when(!note.is_empty(), |d| {
                    d.child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(gpui::SharedString::from(note)),
                    )
                })
        };
        let mut list = v_flex().absolute().w_full().top(px(-self.scroll));
        let lanes = layout::lanes(&self.model.sequence, &self.rows);
        let empty = lanes.is_empty() && self.rows.filter.is_empty();
        for (index, lane) in lanes.into_iter().enumerate() {
            let row = lane.row;
            let element = h_flex()
                .id(("seq-row", index))
                .h(px(lane.height))
                .w_full()
                .pl(rems(0.25 + f32::from(lane.depth)))
                .pr_1()
                .gap_1()
                .flex_shrink_0()
                .items_center()
                .overflow_hidden()
                .border_b_1()
                .border_color(theme.border.opacity(0.5))
                .text_xs()
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.drop_rows(Some(row));
                        this.finish_drag(cx);
                    }),
                )
                // The menu acts on the selection.
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, _, cx| {
                        let (kind, id) = match row {
                            Row::Sub(id) => (Kind::Section, id),
                            Row::Folder(id) => (Kind::Folder, id),
                            Row::Object(id) => (Kind::Binding, id),
                            Row::Track(id) => (Kind::Track, id),
                        };
                        this.model.select(|s| s.pick(kind, &[id], false));
                        cx.notify();
                    }),
                );
            let child = match row {
                Row::Sub(id) => self.sub_row(element, id, cx),
                Row::Folder(folder) => self.folder_row(element, folder, cx),
                Row::Object(binding) => self.object_row(element, binding, cx),
                Row::Track(track) => self.track_row(element, track, index, cx),
            };
            let entity = cx.entity();
            let child = child.map(|child| {
                child.context_menu(move |menu, _, cx| row_menu(menu, &entity, row, cx))
            });
            list = list.children(child);
        }
        v_flex()
            .id("seq-names")
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_drag(cx)),
            )
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                let delta = event.delta.pixel_delta(px(20.0));
                this.scroll_rows(-delta.y.as_f32());
                cx.notify();
            }))
            .size_full()
            .border_r_1()
            .border_color(theme.border)
            .child(
                div()
                    .h(px(RULER_HEIGHT))
                    .px_2()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .bg(theme.secondary)
                    .border_b_1()
                    .border_color(theme.border)
                    .gap_1()
                    .child(div().flex_1().child(TextInput::new(&search).xsmall()))
                    .when(!self.model.solo.is_empty(), |d| {
                        d.child(
                            Button::new("seq-solo-clear")
                                .label("Solo ×")
                                .tooltip(t!("Tracks.ShowAll"))
                                .xsmall()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.model.clear_solo();
                                    cx.notify();
                                })),
                        )
                    })
                    .child(self.world_button(cx))
                    .child(self.clip_button(cx))
                    .child(
                        Button::new("seq-new-folder")
                            .icon(IconName::FolderPlus)
                            .tooltip(t!("Tracks.NewFolderTip"))
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.new_folder();
                                cx.notify();
                            })),
                    ),
            )
            .child(header(
                t!("Tracks.CameraOutput"),
                t!("Tracks.CameraOutputHint"),
                STRIP_HEIGHT,
            ))
            .child(
                header(t!("Tracks.CameraCuts"), "".into(), CUTS_HEIGHT).on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.drop_rows(None);
                        this.finish_drag(cx);
                    }),
                ),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(list)
                    .when(empty, |d| {
                        d.child(
                            div()
                                .p_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(t!("Tracks.EmptyHint").to_string()),
                        )
                    }),
            )
            .child(
                div()
                    .h(px(NAV_HEIGHT))
                    .px_2()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t!("Tracks.Overview").to_string()),
            )
    }
}

/// The right-click menu of `row`.
fn row_menu(
    mut menu: PopupMenu,
    entity: &Entity<SequencerEditor>,
    row: Row,
    cx: &App,
) -> PopupMenu {
    let item = |menu: PopupMenu,
                label: String,
                run: Box<
        dyn Fn(&mut SequencerEditor, &mut Window, &mut Context<SequencerEditor>),
    >| {
        let entity = entity.clone();
        menu.menu_handler(label, move |window, cx| {
            entity.update(cx, |this, cx| {
                run(this, window, cx);
                cx.notify();
            });
        })
    };
    if let Row::Sub(id) = row {
        menu = take_items(menu, entity, id, cx);
        return item(
            menu,
            t!("Tracks.Delete").into(),
            Box::new(|this, _, _| this.delete_selection()),
        );
    }
    menu = item(
        menu,
        t!("Tracks.NewFolder").into(),
        Box::new(|this, _, _| this.new_folder()),
    );
    if let Row::Object(binding) = row {
        menu = super::clips::span_track_items(menu, entity, binding);
    }
    if let Row::Folder(folder) = row {
        menu = item(
            menu,
            t!("Tracks.Rename").into(),
            Box::new(move |this, window, cx| this.start_rename(folder, window, cx)),
        );
    }
    let editor = entity.read(cx);
    let sequence = &editor.model.sequence;
    let (binding, inside) = match row {
        Row::Sub(_) => (None, None),
        Row::Folder(id) => sequence
            .folder(id)
            .map_or((None, None), |f| (f.binding, f.parent)),
        Row::Object(id) => (None, sequence.binding(id).and_then(|b| b.folder)),
        Row::Track(id) => sequence
            .track(id)
            .map_or((None, None), |t| (Some(t.binding), t.folder)),
    };
    for folder in &sequence.folders {
        // Those that can hold it, but not the one it is in or itself.
        let inside_itself = matches!(row, Row::Folder(id)
            if sequence.folder_chain(Some(folder.id)).any(|f| f.id == id));
        if folder.binding != binding || inside == Some(folder.id) || inside_itself {
            continue;
        }
        let id = folder.id;
        menu = item(
            menu,
            format!("Move to {}", folder_path(sequence, id)),
            Box::new(move |this, _, _| this.move_selection_to(Some(id))),
        );
    }
    if inside.is_some() {
        menu = item(
            menu,
            t!("Tracks.MoveOut").into(),
            Box::new(|this, _, _| this.move_selection_to(None)),
        );
    }
    let delete = match row {
        Row::Sub(_) => t!("Tracks.Delete"),
        Row::Folder(_) => t!("Tracks.DeleteFolder"),
        Row::Object(_) => t!("Tracks.DeleteObject"),
        Row::Track(_) => t!("Tracks.DeleteTrack"),
    };
    item(
        menu,
        delete.into(),
        Box::new(|this, _, _| this.delete_selection()),
    )
}

/// `outer / inner`.
fn folder_path(sequence: &Sequence, folder: Id) -> String {
    let mut names: Vec<_> = sequence
        .folder_chain(Some(folder))
        .map(|f| f.name.as_str())
        .collect();
    names.reverse();
    names.join(" / ")
}
