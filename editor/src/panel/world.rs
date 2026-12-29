//! The world's tracks (fade, time dilation) and how a sequence stages the game
//! and takes its view.

use gpui::prelude::*;
use gpui::*;
use sequencer_format::{evaluate, BlendCurve, Id, Sequence, TrackData, WorldTrack, WORLD_BINDING};
use ui::button::{Button, ButtonVariants as _};
use ui::popup_menu::{PopupMenu, PopupMenuExt as _};
use ui::Sizable as _;

use super::SequencerEditor;
use crate::selection::Selection;

/// The blend lengths the menu offers, in seconds.
const BLENDS: [f64; 5] = [0.0, 0.25, 0.5, 1.0, 2.0];

impl SequencerEditor {
    /// Add the world track of `kind`, keyed at the playhead with the value
    /// that changes nothing, and select it. One that exists is selected.
    pub(super) fn add_world(&mut self, kind: WorldTrack) -> Id {
        let t = self.model.time;
        let mut id = 0;
        self.model.edit_selecting(|s| {
            let held = s.world_track(kind).is_some();
            id = s.add_world_track(kind);
            if !held {
                s.set_key(id, t, kind.neutral());
            }
            Some(Selection {
                tracks: [id].into(),
                ..Selection::default()
            })
        });
        self.model.select(|s| {
            *s = Selection {
                tracks: [id].into(),
                ..Selection::default()
            }
        });
        id
    }

    /// Key what world track `track` shows at the playhead; false when it is
    /// no world track.
    pub(super) fn key_world(&mut self, track: Id) -> bool {
        let t = self.model.time;
        let Some(found) = self.model.sequence.track(track) else {
            return false;
        };
        let TrackData::Property { property, keys, .. } = &found.data else {
            return false;
        };
        let Some(kind) = (found.binding == WORLD_BINDING)
            .then(|| WorldTrack::of(property))
            .flatten()
        else {
            return false;
        };
        let value = evaluate(keys, t).unwrap_or_else(|| kind.neutral());
        self.model.edit(|s| {
            s.set_key(track, t, value);
        });
        true
    }

    /// The button that adds a world track.
    pub(super) fn world_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        Button::new("seq-new-world")
            .label("+ World")
            .tooltip("A track of the world: fade or time dilation")
            .ghost()
            .xsmall()
            .popup_menu(move |mut menu, _, _| {
                for kind in WorldTrack::ALL {
                    let entity = entity.clone();
                    menu = menu.menu_handler(kind.label(), move |_, cx| {
                        entity.update(cx, |this, cx| {
                            this.add_world(kind);
                            cx.notify();
                        });
                    });
                }
                menu
            })
    }
}

fn checked(on: bool, label: &str) -> String {
    format!("{} {label}", if on { "✓" } else { "  " })
}

fn item(
    menu: PopupMenu,
    entity: &Entity<SequencerEditor>,
    label: String,
    change: impl Fn(&mut Sequence) + Clone + 'static,
) -> PopupMenu {
    let entity = entity.clone();
    menu.menu_handler(label, move |_, cx| {
        entity.update(cx, |this, cx| {
            this.model.edit(change.clone());
            cx.notify();
        });
    })
}

/// The entries of the Playback menu for what a sequence does to the game while
/// it plays and how its view blends.
pub(super) fn staging_items(
    mut menu: PopupMenu,
    entity: &Entity<SequencerEditor>,
    settings: &sequencer_format::PlaySettings,
) -> PopupMenu {
    let skip = if settings.skip_action.is_empty() {
        "none".to_owned()
    } else {
        settings.skip_action.clone()
    };
    menu = item(
        menu,
        entity,
        checked(settings.lock_input, &format!("Lock input (but `{skip}`)")),
        |s| s.settings.lock_input ^= true,
    );
    menu = item(
        menu,
        entity,
        checked(settings.hide_hud, "Hide the HUD"),
        |s| s.settings.hide_hud ^= true,
    );
    for seconds in BLENDS {
        let label = checked(
            settings.blend_in == seconds,
            &format!("Blend in {seconds} s"),
        );
        menu = item(menu, entity, label, move |s| s.settings.blend_in = seconds);
    }
    for seconds in BLENDS {
        let label = checked(
            settings.blend_out == seconds,
            &format!("Blend out {seconds} s"),
        );
        menu = item(menu, entity, label, move |s| s.settings.blend_out = seconds);
    }
    for curve in BlendCurve::ALL {
        let label = checked(
            settings.blend_curve == curve,
            &format!("Blend: {}", curve.label()),
        );
        menu = item(menu, entity, label, move |s| s.settings.blend_curve = curve);
    }
    menu
}
