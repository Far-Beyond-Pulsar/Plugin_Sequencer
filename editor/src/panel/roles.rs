//! The details of one object of the sequence: the level object it poses, or
//! the role a play call or a player component fills, and its default.

use gpui::prelude::*;
use gpui::*;
use sequencer_format::{Id, Target};
use ui::button::{Button, ButtonVariants as _};
use ui::{ActiveTheme, Sizable as _};

use super::SequencerEditor;
use crate::level;

impl SequencerEditor {
    /// Make `binding` a role (keeping its object as the default), or fix it to
    /// its role's default.
    pub(super) fn set_role(&mut self, binding: Id, role: bool) {
        let Some(target) = self.model.sequence.binding(binding).map(|b| &b.target) else {
            return;
        };
        let target = match (target, role) {
            (Target::Object(id), true) => Target::Role {
                default: Some(id.clone()),
            },
            (Target::Role { default: Some(id) }, false) => Target::Object(id.clone()),
            (Target::Role { default: None }, false) => {
                self.model.status = "Give the role a default object first".into();
                return;
            }
            _ => return,
        };
        self.model.edit(|s| s.set_target(binding, target));
    }

    /// Point `binding` (its default, for a role) at the object selected in the
    /// level.
    pub(super) fn bind_selection(&mut self, binding: Id) {
        let selected = self
            .model
            .scene()
            .and_then(|scene| level::selected(&scene.read().world));
        let Some(object) = selected else {
            self.model.status = "Select an object in the level first".into();
            return;
        };
        self.set_object(binding, object.id);
    }

    /// Point `binding` (its default, for a role) at the object `id`.
    pub(super) fn set_object(&mut self, binding: Id, id: String) {
        let Some(target) = self.model.sequence.binding(binding).map(|b| &b.target) else {
            return;
        };
        let target = match target {
            Target::Object(_) => Target::Object(id),
            Target::Role { .. } => Target::Role { default: Some(id) },
            Target::Spawned(_) => {
                self.model.status = "A spawned object is made by the sequence".into();
                return;
            }
        };
        self.model.edit(|s| s.set_target(binding, target));
    }

    pub(super) fn binding_details(
        &self,
        mut body: Stateful<Div>,
        id: Id,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let muted = cx.theme().muted_foreground;
        let Some(binding) = self.model.sequence.binding(id) else {
            return body;
        };
        let name = binding.name.clone();
        if let Target::Spawned(spawn) = &binding.target {
            return body
                .child(format!("Spawned › {name}"))
                .child(div().text_color(muted).child(format!(
                    "A {} made when the sequence starts and removed when it ends",
                    spawn.class
                )));
        }
        let (role, object) = match &binding.target {
            Target::Object(object) => (false, Some(object.clone())),
            Target::Role { default } => (true, default.clone()),
            Target::Spawned(_) => return body,
        };
        // By name while the level has it.
        let shown = object.as_ref().map(|object| {
            self.model
                .scene()
                .and_then(|scene| {
                    let scene = scene.read();
                    level::objects(&scene.world)
                        .into_iter()
                        .find(|(o, _)| o.id == *object)
                        .map(|(o, _)| o.name)
                })
                .unwrap_or_else(|| format!("{object} (not in the open level)"))
        });
        let line = match (role, shown) {
            (false, Some(shown)) => format!("Object: {shown}"),
            (true, Some(shown)) => format!("Default: {shown}"),
            (_, None) => "No default: skipped unless the play fills it".into(),
        };
        body = body
            .child(format!("{} › {name}", if role { "Role" } else { "Object" }))
            .child(div().text_color(muted).child(line))
            .child(
                Button::new("seq-bind-selection")
                    .label(if role {
                        "Default from level selection"
                    } else {
                        "Use level selection"
                    })
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.bind_selection(id);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("seq-toggle-role")
                    .label(if role { "Fix to object" } else { "Make role" })
                    .tooltip("A role is filled by name by each play call or player component")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_role(id, !role);
                        cx.notify();
                    })),
            );
        if role && object.is_some() {
            body = body.child(
                Button::new("seq-clear-default")
                    .label("Clear default")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model
                            .edit(|s| s.set_target(id, Target::Role { default: None }));
                        cx.notify();
                    })),
            );
        }
        body.child(
            Button::new("seq-rename-binding")
                .label("Rename")
                .ghost()
                .xsmall()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.start_rename(id, window, cx);
                    cx.notify();
                })),
        )
        .child(
            Button::new("seq-delete-binding")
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
