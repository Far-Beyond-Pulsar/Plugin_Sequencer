//! The "+ Object" dropdown: the selection first, then every object of the
//! level, narrowed by what is typed.

use gpui::prelude::*;
use gpui::*;
use sequencer_format::{Spawnable, Target};
use ui::input::{InputEvent, InputState, TextInput};
use ui::{h_flex, v_flex, ActiveTheme, IconName, Sizable as _};

use super::SequencerEditor;
use crate::level::{self, LevelObject};
use crate::selection::Selection;

const ROW: f32 = 26.0;

/// The project's classes by name, which a sequence can spawn.
pub(super) fn class_names() -> Vec<String> {
    let registry = engine_backend::scene::classes::project_class_registry();
    let mut names: Vec<String> = registry.entries().iter().map(|e| e.name.clone()).collect();
    names.sort_by_key(|name| name.to_lowercase());
    names
}

/// The open dropdown.
pub(super) struct ObjectMenu {
    search: Entity<InputState>,
    _subscription: Subscription,
    /// Every object of the level, by name, as of when it opened.
    objects: Vec<(LevelObject, bool)>,
    /// The level editor's selection then.
    selection: Option<LevelObject>,
    /// The project's classes, as of when it opened.
    classes: Vec<String>,
}

impl ObjectMenu {
    fn matching(&self, filter: &str) -> Vec<(LevelObject, bool)> {
        let filter = filter.to_lowercase();
        self.objects
            .iter()
            .filter(|(object, _)| object.name.to_lowercase().contains(&filter))
            .cloned()
            .collect()
    }
}

impl SequencerEditor {
    pub(super) fn toggle_object_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.object_menu.take().is_some() {
            return;
        }
        let Some(scene) = self.model.scene() else {
            self.model.status = "Open the sequence's level to add its objects".into();
            return;
        };
        let (objects, selection) = {
            let scene = scene.read();
            (level::objects(&scene.world), level::selected(&scene.world))
        };
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search objects"));
        let subscription = cx.subscribe_in(&search, window, |this, search, event, window, cx| {
            match event {
                InputEvent::Change => cx.notify(),
                // Enter takes the first match.
                InputEvent::PressEnter { .. } => {
                    let filter = search.read(cx).value().to_string();
                    let first = this
                        .object_menu
                        .as_ref()
                        .and_then(|menu| menu.matching(&filter).into_iter().next());
                    if let Some((object, _)) = first {
                        this.pick_object(object, window, cx);
                    }
                }
                _ => {}
            }
        });
        search.update(cx, |search, cx| search.focus(window, cx));
        self.object_menu = Some(ObjectMenu {
            search,
            _subscription: subscription,
            objects,
            selection,
            classes: class_names(),
        });
    }

    fn close_object_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.object_menu = None;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn pick_object(&mut self, object: LevelObject, window: &mut Window, cx: &mut Context<Self>) {
        self.add_object(object);
        self.close_object_menu(window, cx);
    }

    /// Whether the object is already in the sequence.
    fn is_bound(&self, id: &str) -> bool {
        self.model
            .sequence
            .bindings
            .iter()
            .any(|b| matches!(&b.target, Target::Object(bound) if bound == id))
    }

    pub(super) fn add_object(&mut self, object: LevelObject) {
        if self.is_bound(&object.id) {
            self.model.status = format!("{} is already in the sequence", object.name);
            return;
        }
        self.model.edit(|s| {
            s.add_binding(object.name, Target::Object(object.id));
        });
    }

    /// A binding the sequence spawns an object of `class` for, selected. It
    /// starts where the level's selected object is.
    pub(super) fn add_spawned(&mut self, class: &str) {
        let position = self.model.scene().and_then(|scene| {
            let scene = scene.read();
            let object = level::selected(&scene.world)?;
            level::camera_pose(&scene.world, &object.id).map(|pose| pose.position)
        });
        let spawn = Spawnable {
            position: position.unwrap_or_default(),
            ..Spawnable::of_class(class)
        };
        let name = class.to_owned();
        self.model.edit_selecting(|s| {
            let id = s.add_spawned(&name, spawn);
            Some(Selection {
                bindings: [id].into(),
                ..Selection::default()
            })
        });
    }

    /// An object track group no object is chosen for yet, selected.
    pub(super) fn new_role(&mut self) {
        self.model.edit_selecting(|s| {
            let id = s.add_role("Role");
            Some(Selection {
                bindings: [id].into(),
                ..Selection::default()
            })
        });
    }

    fn object_item(
        &self,
        id: impl Into<ElementId>,
        object: LevelObject,
        label: String,
        note: &'static str,
        icon: IconName,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme().clone();
        let bound = self.is_bound(&object.id);
        h_flex()
            .id(id)
            .h(px(ROW))
            .w_full()
            .px_2()
            .gap_2()
            .items_center()
            .flex_shrink_0()
            .rounded(cx.theme().radius)
            .text_xs()
            .child(ui::Icon::new(icon).xsmall())
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(div().text_color(theme.muted_foreground).child(if bound {
                "added"
            } else {
                note
            }))
            .when(bound, |d| d.text_color(theme.muted_foreground))
            .when(!bound, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(theme.secondary))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick_object(object.clone(), window, cx);
                    }))
            })
    }

    pub(super) fn object_dropdown(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let theme = cx.theme().clone();
        let menu = self.object_menu.as_ref()?;
        let search = menu.search.clone();
        let selection = menu.selection.clone();
        let matches = menu.matching(&search.read(cx).value());
        let filter = search.read(cx).value().to_lowercase();
        let classes: Vec<String> = menu
            .classes
            .iter()
            .filter(|class| class.to_lowercase().contains(&filter))
            .cloned()
            .collect();
        let count = matches.len();

        let pick_selection = match selection {
            Some(object) => {
                let label = format!("Pick from selection: {}", object.name);
                self.object_item(
                    "seq-pick-selection",
                    object,
                    label,
                    "",
                    IconName::CursorPointer,
                    cx,
                )
                .into_any_element()
            }
            None => h_flex()
                .h(px(ROW))
                .px_2()
                .items_center()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Pick from selection: nothing is selected")
                .into_any_element(),
        };
        let list = uniform_list(
            "seq-object-list",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|i| matches.get(i).cloned().map(|found| (i, found)))
                    .map(|(i, (object, camera))| {
                        let label = object.name.clone();
                        let icon = if camera {
                            IconName::VideoCamera
                        } else {
                            IconName::Cube
                        };
                        this.object_item(("seq-object-item", i), object, label, "", icon, cx)
                    })
                    .collect()
            }),
        )
        .flex_1()
        .min_h_0();

        Some(
            v_flex()
                .absolute()
                .top(px(38.))
                .right(px(8.))
                .w(px(320.))
                .h(px(380.))
                .p_1()
                .gap_1()
                .occlude()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .rounded(cx.theme().radius)
                .shadow_lg()
                .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                    this.close_object_menu(window, cx);
                }))
                // Typing here is not a timeline shortcut.
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        this.close_object_menu(window, cx);
                    }
                    cx.stop_propagation();
                }))
                .child(TextInput::new(&search).xsmall())
                .child(pick_selection)
                .child(
                    h_flex()
                        .id("seq-new-role")
                        .h(px(ROW))
                        .w_full()
                        .px_2()
                        .gap_2()
                        .items_center()
                        .flex_shrink_0()
                        .rounded(cx.theme().radius)
                        .text_xs()
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.secondary))
                        .child(ui::Icon::new(IconName::Plus).xsmall())
                        .child("New role (filled when it is played)")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.new_role();
                            this.close_object_menu(window, cx);
                        })),
                )
                .child(div().h(px(1.)).w_full().flex_shrink_0().bg(theme.border))
                .child(list)
                .when(!classes.is_empty(), |d| {
                    d.child(div().h(px(1.)).w_full().flex_shrink_0().bg(theme.border))
                        .child(
                            v_flex()
                                .id("seq-spawn-list")
                                .max_h(px(4. * ROW))
                                .flex_shrink_0()
                                .overflow_y_scroll()
                                .children(classes.into_iter().enumerate().map(|(i, class)| {
                                    h_flex()
                                        .id(("seq-spawn-item", i))
                                        .h(px(ROW))
                                        .w_full()
                                        .px_2()
                                        .gap_2()
                                        .items_center()
                                        .flex_shrink_0()
                                        .rounded(cx.theme().radius)
                                        .text_xs()
                                        .cursor_pointer()
                                        .hover(|d| d.bg(theme.secondary))
                                        .child(ui::Icon::new(IconName::Plus).xsmall())
                                        .child(format!("Spawn {class}"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.add_spawned(&class);
                                            this.close_object_menu(window, cx);
                                        }))
                                })),
                        )
                })
                .when(count == 0, |d| {
                    d.child(
                        div()
                            .px_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("No object matches"),
                    )
                }),
        )
    }
}
