//! The inspector of a clip, a subtitle or a marker (with what the playhead
//! does there).

use gpui::prelude::*;
use gpui::*;
use sequencer_format::{ChoiceOption, Id, MarkerAction, Sequence, SubtitleClip, TimelineClip};
use ui::button::{Button, ButtonVariants as _};
use ui::input::{InputEvent, InputState, TextInput};
use ui::popup_menu::PopupMenuExt as _;
use ui::{h_flex, ActiveTheme as _, Selectable as _, Sizable as _};

use super::SequencerEditor;

/// Which text of an item is being typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field {
    Text,
    Speaker,
    MarkerName,
    /// The label of this choice option.
    Option(usize),
}

/// The text field open in the inspector.
pub(super) struct SpanInput {
    id: Id,
    field: Field,
    input: Entity<InputState>,
    _subscription: Subscription,
}

impl SequencerEditor {
    fn commit_field(&mut self, id: Id, field: Field, value: String) {
        self.model.edit(|s| match field {
            Field::Text => {
                s.edit_subtitle(id, |l| l.text = value);
            }
            Field::Speaker => {
                s.edit_subtitle(id, |l| l.speaker = value);
            }
            Field::MarkerName => {
                if !value.trim().is_empty() {
                    s.rename_marker(id, value.trim());
                }
            }
            Field::Option(index) => edit_choice(s, id, |options, _| {
                if let Some(option) = options.get_mut(index) {
                    option.label = value;
                }
            }),
        });
    }

    /// A value that turns into a text field when clicked.
    fn text_value(
        &mut self,
        id: Id,
        field: Field,
        label: &str,
        value: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let row = h_flex()
            .gap_1()
            .child(div().text_color(muted).child(label.to_owned()));
        if let Some(open) = self
            .span_input
            .as_ref()
            .filter(|open| open.id == id && open.field == field)
        {
            return row
                .child(div().flex_1().child(TextInput::new(&open.input).xsmall()))
                .into_any_element();
        }
        let key = match field {
            Field::Text => 0,
            Field::Speaker => 1,
            Field::MarkerName => 2,
            Field::Option(index) => 3 + index,
        };
        let shown = if value.is_empty() {
            "(none)".to_owned()
        } else {
            value.clone()
        };
        row.child(
            Button::new(("seq-field", key))
                .label(shown)
                .ghost()
                .xsmall()
                .on_click(cx.listener(move |this, _, window, cx| {
                    let input =
                        cx.new(|cx| InputState::new(window, cx).default_value(value.clone()));
                    let subscription =
                        cx.subscribe_in(&input, window, |this, _, event, window, cx| {
                            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                                if let Some(open) = this.span_input.take() {
                                    let value = open.input.read(cx).value().to_string();
                                    this.commit_field(open.id, open.field, value);
                                    if matches!(event, InputEvent::PressEnter { .. }) {
                                        window.focus(&this.focus_handle, cx);
                                    }
                                    cx.notify();
                                }
                            }
                        });
                    input.update(cx, |input, cx| input.focus(window, cx));
                    this.span_input = Some(SpanInput {
                        id,
                        field,
                        input,
                        _subscription: subscription,
                    });
                    cx.notify();
                })),
        )
        .into_any_element()
    }

    fn delete_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("seq-span-delete")
            .label("Delete")
            .xsmall()
            .on_click(cx.listener(|this, _, _, cx| {
                this.delete_selection();
                cx.notify();
            }))
    }

    /// The inspector rows of the clip, subtitle or marker `id`; `None` when
    /// `id` is none of those.
    pub(super) fn span_details(
        &mut self,
        id: Id,
        cx: &mut Context<Self>,
    ) -> Option<Vec<AnyElement>> {
        let sequence = self.model.sequence.clone();
        if let Some((_, clip)) = sequence.clip(id) {
            return Some(self.clip_details(&sequence, &clip.clone(), cx));
        }
        if let Some((_, line)) = sequence.subtitle(id) {
            return Some(self.line_details(&sequence, &line.clone(), cx));
        }
        sequence.marker(id)?;
        Some(self.marker_details(&sequence, id, cx))
    }

    fn clip_details(
        &mut self,
        sequence: &Sequence,
        clip: &TimelineClip,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let muted = cx.theme().muted_foreground;
        let id = clip.id;
        let line = |text: String| div().text_color(muted).child(text).into_any_element();
        let mut rows = vec![
            div()
                .child(format!("Clip › {}", clip.asset))
                .into_any_element(),
            line(format!("Starts {}", sequence.timecode(clip.start))),
            line(format!("Length {}", sequence.timecode(clip.length))),
            line(format!("Offset {}", sequence.timecode(clip.offset))),
            line(format!(
                "Fades in {}, out {}",
                sequence.timecode(clip.ease_in),
                sequence.timecode(clip.ease_out)
            )),
        ];
        let mut rates = h_flex()
            .gap_1()
            .child(div().text_color(muted).child("Rate"));
        for (index, rate) in [0.5, 1.0, 1.5, 2.0].into_iter().enumerate() {
            rates = rates.child(
                Button::new(("seq-rate", index))
                    .label(format!("{rate}x"))
                    .ghost()
                    .xsmall()
                    .selected(clip.rate == rate)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model.edit(|s| {
                            s.edit_clip(id, |c| c.rate = rate);
                        });
                        cx.notify();
                    })),
            );
        }
        rows.push(rates.into_any_element());
        rows.push(
            Button::new("seq-loop-clip")
                .label("Loop the asset")
                .ghost()
                .xsmall()
                .selected(clip.looping)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.model.edit(|s| {
                        s.edit_clip(id, |c| c.looping ^= true);
                    });
                    cx.notify();
                }))
                .into_any_element(),
        );
        rows.push(
            h_flex()
                .gap_1()
                .child(
                    Button::new("seq-blade")
                        .label("Split at playhead")
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.split_selected_spans();
                            cx.notify();
                        })),
                )
                .child(self.delete_button(cx))
                .into_any_element(),
        );
        rows.push(line(
            "Drag edges to trim, the top corners to fade, Alt-drag to slip.".into(),
        ));
        rows
    }

    fn line_details(
        &mut self,
        sequence: &Sequence,
        line: &SubtitleClip,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let muted = cx.theme().muted_foreground;
        let id = line.id;
        let text = |text: String| div().text_color(muted).child(text).into_any_element();
        let mut rows = vec![
            div().child("Subtitle").into_any_element(),
            self.text_value(id, Field::Text, "Text", line.text.clone(), cx),
            self.text_value(id, Field::Speaker, "Speaker", line.speaker.clone(), cx),
            text(format!("Starts {}", sequence.timecode(line.start))),
            text(format!("Length {}", sequence.timecode(line.length))),
        ];
        let mut areas = h_flex()
            .gap_1()
            .child(div().text_color(muted).child("Safe area"));
        for (index, area) in [0.0f32, 0.05, 0.1].into_iter().enumerate() {
            areas = areas.child(
                Button::new(("seq-safe", index))
                    .label(format!("{}%", (area * 100.0).round()))
                    .ghost()
                    .xsmall()
                    .selected(line.safe_area == area)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model.edit(|s| {
                            s.edit_subtitle(id, |l| l.safe_area = area);
                        });
                        cx.notify();
                    })),
            );
        }
        rows.push(areas.into_any_element());
        rows.push(self.delete_button(cx).into_any_element());
        rows
    }

    /// A button naming a marker, with a menu of the others.
    fn target_menu(
        &self,
        key: usize,
        current: &str,
        sequence: &Sequence,
        cx: &mut Context<Self>,
        pick: impl Fn(&mut Sequence, String) + Clone + 'static,
    ) -> AnyElement {
        let entity = cx.entity();
        let names: Vec<String> = sequence.markers.iter().map(|m| m.name.clone()).collect();
        Button::new(("seq-target", key))
            .label(if current.is_empty() {
                "(pick a marker)".to_owned()
            } else {
                format!("to {current}")
            })
            .ghost()
            .xsmall()
            .popup_menu(move |mut menu, _, _| {
                for name in &names {
                    let (entity, name, pick) = (entity.clone(), name.clone(), pick.clone());
                    menu = menu.menu_handler(name.clone(), move |_, cx| {
                        let (name, pick) = (name.clone(), pick.clone());
                        entity.update(cx, |this, cx| {
                            this.model.edit(|s| pick(s, name));
                            cx.notify();
                        });
                    });
                }
                menu
            })
            .into_any_element()
    }

    fn marker_details(
        &mut self,
        sequence: &Sequence,
        id: Id,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let muted = cx.theme().muted_foreground;
        let Some(marker) = sequence.marker(id).cloned() else {
            return Vec::new();
        };
        let mut rows = vec![
            div().child("Marker").into_any_element(),
            self.text_value(id, Field::MarkerName, "Name", marker.name.clone(), cx),
            div()
                .text_color(muted)
                .child(format!("At {}", sequence.timecode(marker.t)))
                .into_any_element(),
        ];
        // The marker a new action goes to: the one before, else itself.
        let back = sequence
            .markers
            .iter()
            .filter(|m| m.t < marker.t)
            .max_by_key(|m| m.t)
            .unwrap_or(&marker)
            .name
            .clone();
        let kinds: [(&str, Option<MarkerAction>); 4] = [
            ("Nothing", None),
            ("Jump", Some(MarkerAction::Jump { to: back.clone() })),
            ("Loop", Some(MarkerAction::Loop { to: back.clone() })),
            (
                "Choice",
                Some(MarkerAction::Choice {
                    options: vec![ChoiceOption {
                        label: "Continue".into(),
                        to: marker.name.clone(),
                    }],
                    default: 0,
                }),
            ),
        ];
        let mut actions = h_flex().gap_1();
        for (index, (label, action)) in kinds.into_iter().enumerate() {
            let selected = action.as_ref().map(std::mem::discriminant)
                == marker.action.as_ref().map(std::mem::discriminant);
            actions = actions.child(
                Button::new(("seq-action", index))
                    .label(label)
                    .ghost()
                    .xsmall()
                    .selected(selected)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !selected {
                            let action = action.clone();
                            this.model.edit(|s| {
                                s.set_marker_action(id, action);
                            });
                        }
                        cx.notify();
                    })),
            );
        }
        rows.push(actions.into_any_element());
        match &marker.action {
            Some(MarkerAction::Jump { to }) => {
                rows.push(self.target_menu(0, to, sequence, cx, move |s, to| {
                    s.set_marker_action(id, Some(MarkerAction::Jump { to }));
                }));
            }
            Some(MarkerAction::Loop { to }) => {
                rows.push(self.target_menu(0, to, sequence, cx, move |s, to| {
                    s.set_marker_action(id, Some(MarkerAction::Loop { to }));
                }));
                rows.push(
                    div()
                        .text_color(muted)
                        .child("Loops until sequence::release.")
                        .into_any_element(),
                );
            }
            Some(MarkerAction::Choice { options, default }) => {
                for (index, option) in options.iter().enumerate() {
                    let label = option.label.clone();
                    rows.push(self.text_value(id, Field::Option(index), "Option", label, cx));
                    let target = self.target_menu(index, &option.to, sequence, cx, move |s, to| {
                        edit_choice(s, id, |options, _| {
                            if let Some(option) = options.get_mut(index) {
                                option.to = to.clone();
                            }
                        });
                    });
                    let is_default = *default == index;
                    rows.push(
                        h_flex()
                            .gap_1()
                            .child(target)
                            .child(
                                Button::new(("seq-default", index))
                                    .label("On skip")
                                    .tooltip("What a skip takes")
                                    .ghost()
                                    .xsmall()
                                    .selected(is_default)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.model.edit(|s| {
                                            edit_choice(s, id, |_, default| *default = index)
                                        });
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(("seq-option-remove", index))
                                    .label("Remove")
                                    .ghost()
                                    .xsmall()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.model.edit(|s| {
                                            edit_choice(s, id, |options, default| {
                                                if options.len() > 1 && index < options.len() {
                                                    options.remove(index);
                                                    *default = (*default).min(options.len() - 1);
                                                }
                                            })
                                        });
                                        cx.notify();
                                    })),
                            )
                            .into_any_element(),
                    );
                }
                let name = marker.name.clone();
                rows.push(
                    Button::new("seq-option-add")
                        .label("Add option")
                        .xsmall()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let name = name.clone();
                            this.model.edit(|s| {
                                edit_choice(s, id, |options, _| {
                                    options.push(ChoiceOption {
                                        label: format!("Option {}", options.len() + 1),
                                        to: name.clone(),
                                    });
                                })
                            });
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
            None => {}
        }
        rows.push(self.delete_button(cx).into_any_element());
        rows
    }
}

/// Change the options and default of the choice at marker `id`.
pub(super) fn edit_choice(
    sequence: &mut Sequence,
    id: Id,
    change: impl FnOnce(&mut Vec<ChoiceOption>, &mut usize),
) {
    let Some(MarkerAction::Choice {
        mut options,
        mut default,
    }) = sequence.marker(id).and_then(|m| m.action.clone())
    else {
        return;
    };
    change(&mut options, &mut default);
    sequence.set_marker_action(id, Some(MarkerAction::Choice { options, default }));
}
