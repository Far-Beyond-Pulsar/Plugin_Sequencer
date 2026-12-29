//! The track list beside the lanes, scrolled with them.

use gpui::prelude::*;
use gpui::*;
use sequencer_format::{Id, Onto, TrackData, Value};
use ui::button::{Button, ButtonVariants as _};
use ui::input::{InputEvent, InputState, TextInput};
use ui::popup_menu::PopupMenuExt as _;
use ui::PixelsExt as _;
use ui::{h_flex, v_flex, ActiveTheme, IconName, Selectable as _, Sizable as _};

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
                    if kind == Kind::Track {
                        let tracks = this.model.selection.tracks.clone();
                        this.drag = Some(Drag::Rows {
                            tracks,
                            copy: event.modifiers.alt,
                        });
                    }
                    cx.notify();
                }),
            )
    }

    /// Dropping dragged tracks on an object's row: Alt copies them there.
    fn drop_rows(&mut self, binding: Id) {
        let Some(Drag::Rows { tracks, copy: true }) = &self.drag else {
            return;
        };
        let from_elsewhere = tracks.iter().any(|id| {
            self.model
                .sequence
                .track(*id)
                .is_some_and(|t| t.binding != binding)
        });
        if !from_elsewhere {
            return;
        }
        let mut picked = self.model.selection.picked();
        let none = Default::default();
        (picked.keys, picked.bindings, picked.shots) = (&none, &none, &none);
        picked.tracks = tracks;
        let Some(clip) = self.model.sequence.copy(picked) else {
            return;
        };
        self.drag = None;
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

    fn search_box(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some((input, _)) = &self.search {
            return input.clone();
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search tracks"));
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
                    .px(px(2.))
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

    fn object_row(&mut self, row: Div, binding: Id, cx: &mut Context<Self>) -> Option<Div> {
        let found = self.model.sequence.binding(binding)?;
        let name = found.name.clone();
        let color = binding_color(&self.model.sequence, binding);
        let collapsed = self.rows.collapsed.contains(&binding);
        let number = self.camera_bindings().iter().position(|c| *c == binding);
        let object = self.model.object_of(binding).map(str::to_owned);
        let wanted = self.model.sequence.level.clone();
        let entity = cx.entity();
        let fold = Button::new(("seq-fold", binding as usize))
            .icon(if collapsed {
                IconName::NavArrowRight
            } else {
                IconName::NavArrowDown
            })
            .ghost()
            .xsmall()
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.rows.collapsed.remove(&binding) {
                    this.rows.collapsed.insert(binding);
                }
                cx.notify();
            }));
        let add = Button::new(("seq-add", binding as usize))
            .icon(IconName::Plus)
            .tooltip("Add a property or event track from any component")
            .ghost()
            .xsmall()
            .popup_menu(move |mut menu, _, _| {
                let options = match (&object, level::scene(wanted.as_deref())) {
                    (Some(id), Some(scene)) => level::addable(&mut scene.write().world, id),
                    _ => Vec::new(),
                };
                if options.is_empty() {
                    return menu.label("The object is not in the open level");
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
        let name = self
            .row_name(
                ("seq-object-name", binding as usize),
                Kind::Binding,
                binding,
                cx,
            )
            .truncate()
            .child(name);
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
            .child(add),
        )
    }

    fn track_row(
        &mut self,
        row: Div,
        track: Id,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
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
        };
        let toggle = |id: &'static str, label: &'static str, tooltip: &'static str, on: bool| {
            Button::new((id, index))
                .label(label)
                .tooltip(tooltip)
                .ghost()
                .xsmall()
                .selected(on)
        };
        let mute =
            toggle("seq-mute", "M", "Mute", muted).on_click(cx.listener(move |this, _, _, cx| {
                this.model.edit(|s| {
                    if let Some(t) = s.tracks.iter_mut().find(|t| t.id == track) {
                        t.muted ^= true;
                    }
                });
                cx.notify();
            }));
        let lock =
            toggle("seq-lock", "L", "Lock", locked).on_click(cx.listener(move |this, _, _, cx| {
                this.model.edit(|s| {
                    if let Some(t) = s.tracks.iter_mut().find(|t| t.id == track) {
                        t.locked ^= true;
                    }
                });
                cx.notify();
            }));
        let curve = Button::new(("seq-curve", index))
            .icon(IconName::GraphUp)
            .tooltip("Show as a curve (C)")
            .ghost()
            .xsmall()
            .selected(self.rows.curves.contains(&track))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_curve(track);
                cx.notify();
            }));
        let remove = Button::new(("seq-remove", index))
            .icon(IconName::Close)
            .tooltip("Remove the track")
            .ghost()
            .xsmall()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.model.edit(|s| s.remove_track(track));
                cx.notify();
            }));
        let key = toggle(
            "seq-key",
            "◆",
            "Key the level's current value at the playhead",
            false,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.key_from_level(track);
            cx.notify();
        }));
        let values = self.value_fields(track, cx);
        let label = self.row_name(("seq-track-name", index), Kind::Track, track, cx);
        let selected = self.model.selection.tracks.contains(&track);
        Some(
            row.pl(px(22.))
                .when(selected, |d| d.bg(theme.info.opacity(0.3)))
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
                .child(mute)
                .child(lock)
                .child(remove),
        )
    }

    pub(super) fn side(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let search = self.search_box(window, cx);
        let header = |text: &'static str, note: &'static str, height: f32| {
            v_flex()
                .h(px(height))
                .px_2()
                .flex_shrink_0()
                .justify_center()
                .border_b_1()
                .border_color(theme.border)
                .text_xs()
                .child(text)
                .when(!note.is_empty(), |d| {
                    d.child(div().text_color(theme.muted_foreground).child(note))
                })
        };
        let mut list = v_flex().absolute().w_full().top(px(-self.scroll));
        let lanes = layout::lanes(&self.model.sequence, &self.rows);
        for (index, lane) in lanes.into_iter().enumerate() {
            let element = h_flex()
                .h(px(lane.height))
                .w_full()
                .px_1()
                .gap_1()
                .flex_shrink_0()
                .items_center()
                .overflow_hidden()
                .border_b_1()
                .border_color(theme.border.opacity(0.5))
                .text_xs();
            let onto = match lane.row {
                Row::Object(binding) => Some(binding),
                Row::Track(track) => self.model.sequence.track(track).map(|t| t.binding),
            };
            let element = element.on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if let Some(binding) = onto {
                        this.drop_rows(binding);
                    }
                    this.finish_drag(cx);
                }),
            );
            let child = match lane.row {
                Row::Object(binding) => self.object_row(element, binding, cx),
                Row::Track(track) => self.track_row(element, track, index, cx),
            };
            list = list.children(child);
        }
        let empty = self.model.sequence.bindings.is_empty();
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
                    .child(TextInput::new(&search).xsmall()),
            )
            .child(header(
                "Camera output",
                "What the sequence shows, shot by shot",
                STRIP_HEIGHT,
            ))
            .child(header("Camera cuts", "", CUTS_HEIGHT))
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
                                .child("Press + Object to add something from the level."),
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
                    .child("Overview"),
            )
    }
}
