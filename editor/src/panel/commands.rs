//! What the buttons and shortcuts do to the sequence.

use gpui::{App, ClipboardItem};
use sequencer_format::{evaluate, Clip, EventKey, Id, Interp, Onto, Tick, TrackData, Value};
use sequencer_runtime::director::PropertyRef;

use super::SequencerEditor;
use crate::level::{self, Addable};
use crate::selection::Selection;

impl SequencerEditor {
    /// Move to the previous or next cut.
    pub(super) fn jump_cut(&mut self, forward: bool) {
        let starts = self.model.sequence.shots.iter().map(|s| s.start);
        let t = self.model.time;
        let to = if forward {
            starts
                .filter(|s| *s > t)
                .min()
                .unwrap_or(self.model.sequence.duration)
        } else {
            starts.filter(|s| *s < t).max().unwrap_or(0)
        };
        self.model.seek(to);
    }

    pub(super) fn split_shot(&mut self) {
        let t = self.model.time;
        self.model.edit(|s| {
            s.split_shot(t);
        });
    }

    pub(super) fn toggle_curve(&mut self, track: Id) {
        if !self.rows.curves.remove(&track) {
            self.rows.curves.insert(track);
        }
    }

    /// The selected tracks and those of the selected keys, as curves or back.
    pub(super) fn toggle_selected_curves(&mut self) {
        for track in self.model.selection.tracks_touched(&self.model.sequence) {
            self.toggle_curve(track);
        }
    }

    /// The value of property track `track` at the playhead.
    pub(super) fn value_at_playhead(&self, track: Id) -> Option<Value> {
        match &self.model.sequence.track(track)?.data {
            TrackData::Property { keys, .. } => evaluate(keys, self.model.time),
            TrackData::Events(_) => None,
        }
    }

    /// Delete everything selected, as one edit. Locked tracks and what is on
    /// them stay.
    pub(super) fn delete_selection(&mut self) {
        let selected = self.model.selection.clone();
        if selected.is_empty() {
            return;
        }
        self.model.edit(|s| {
            s.delete_keys(&selected.keys);
            s.delete_shots(&selected.sections);
            s.remove_tracks(&selected.tracks);
            s.remove_bindings(&selected.bindings);
        });
    }

    /// Put the selection on the system clipboard; false with nothing to copy.
    pub(super) fn copy_selection(&mut self, cx: &mut App) -> bool {
        let clip = self.model.sequence.copy(self.model.selection.picked());
        let Some(json) = clip.and_then(|clip| clip.to_json().ok()) else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(json));
        self.model.status = "Copied".into();
        true
    }

    pub(super) fn cut_selection(&mut self, cx: &mut App) {
        if self.copy_selection(cx) {
            self.delete_selection();
            self.model.status = "Cut".into();
        }
    }

    /// Paste the clipboard's clip at the playhead.
    pub(super) fn paste(&mut self, cx: &mut App) {
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        match text.as_deref().and_then(Clip::from_json) {
            Some(Ok(clip)) => {
                let at = self.model.time;
                self.paste_clip(&clip, at);
            }
            Some(Err(error)) => self.model.status = format!("Could not paste: {error}"),
            None => self.model.status = "The clipboard holds nothing from a sequence".into(),
        }
    }

    /// One undoable paste, which selects what it made.
    pub(super) fn paste_clip(&mut self, clip: &Clip, at: Tick) {
        let selected = self.model.selection.clone();
        let mut pasted = false;
        self.model.edit_selecting(|s| {
            let made = s.paste(
                clip,
                at,
                Onto {
                    tracks: &selected.tracks,
                    bindings: &selected.bindings,
                },
            );
            pasted = !made.is_empty();
            pasted.then(|| Selection::of_pasted(made))
        });
        self.model.status = if pasted {
            "Pasted".into()
        } else {
            "Nothing could be pasted (is the track locked?)".into()
        };
    }

    /// Copy the selected keys and cuts just after themselves, and the selected
    /// tracks beside themselves. The clipboard is left alone.
    pub(super) fn duplicate_selection(&mut self) {
        let selected = self.model.selection.clone();
        let mut picked = selected.picked();
        // An object is in a sequence once.
        let none = Default::default();
        picked.bindings = &none;
        let Some(clip) = self.model.sequence.copy(picked) else {
            self.model.status = "Select keys, cuts or tracks to duplicate".into();
            return;
        };
        let at = self
            .model
            .sequence
            .picked_span(picked)
            .map_or(0, |(_, end)| end);
        self.model.select(|s| *s = Selection::default());
        self.paste_clip(&clip, at);
    }

    pub(super) fn set_interp(&mut self, interp: Interp) {
        let selected = self.model.selection.clone();
        self.model.edit(|s| s.set_interp(&selected.keys, interp));
    }

    /// Mark the selected events as ones the game depends on, or not.
    pub(super) fn toggle_required(&mut self) {
        let selected = self.model.selection.clone();
        self.model.edit(|s| {
            for track in &mut s.tracks {
                if let TrackData::Events(events) = &mut track.data {
                    for e in events.iter_mut().filter(|e| selected.keys.contains(&e.id)) {
                        e.required ^= true;
                    }
                }
            }
        });
    }

    pub(super) fn add_marker(&mut self) {
        let t = self.model.time;
        let name = format!("Marker {}", self.model.sequence.markers.len() + 1);
        self.model.edit(|s| {
            s.add_marker(t, name);
        });
    }

    pub(super) fn resize(&mut self, by: Tick) {
        self.model.edit(|s| s.set_duration(s.duration + by));
    }

    /// Cut to the nth camera of the bank (number key n).
    pub(super) fn punch_nth(&mut self, n: usize) {
        if let Some(camera) = self.camera_bindings().get(n).copied() {
            let t = self.model.time;
            self.model.edit(|s| s.punch_camera(t, camera));
        }
    }

    /// Add a track for `addable`, keyed (or called) at the playhead.
    pub(super) fn add_track(&mut self, binding: Id, addable: Addable) {
        let t = self.model.time;
        let Some(object) = self.model.object_of(binding).map(str::to_owned) else {
            return;
        };
        let value = match &addable {
            Addable::Property {
                component,
                property,
            } => self.model.scene().and_then(|scene| {
                level::read(
                    &mut scene.write().world,
                    &PropertyRef {
                        object,
                        component: component.clone(),
                        property: property.clone(),
                    },
                )
            }),
            Addable::Event { .. } => None,
        };
        self.rows.collapsed.remove(&binding);
        self.model.edit(|s| match addable {
            Addable::Property {
                component,
                property,
            } => {
                let exists = s.tracks.iter().any(|track| {
                    track.binding == binding
                        && matches!(&track.data, TrackData::Property { component: c, property: p, .. }
                            if *c == component && *p == property)
                });
                if exists {
                    return;
                }
                let track = s.add_track(
                    binding,
                    TrackData::Property {
                        component,
                        property,
                        keys: Vec::new(),
                    },
                );
                if let Some(value) = value {
                    s.set_key(track, t, value);
                }
            }
            Addable::Event { component, method } => {
                let id = s.alloc_id();
                s.add_track(
                    binding,
                    TrackData::Events(vec![EventKey {
                        id,
                        t,
                        component,
                        method,
                        required: false,
                    }]),
                );
            }
        });
    }

    /// Key `track` at the playhead with the value the level has now.
    pub(super) fn key_from_level(&mut self, track: Id) {
        let Some(found) = self.model.sequence.track(track) else {
            return;
        };
        let TrackData::Property {
            component,
            property,
            ..
        } = &found.data
        else {
            return;
        };
        let Some(object) = self.model.object_of(found.binding).map(str::to_owned) else {
            return;
        };
        let target = PropertyRef {
            object,
            component: component.clone(),
            property: property.clone(),
        };
        let value = self
            .model
            .scene()
            .and_then(|s| level::read(&mut s.write().world, &target));
        let Some(value) = value else {
            self.model.status = "The object or property is not in the open level".into();
            return;
        };
        let t = self.model.time;
        self.model.edit(|s| {
            s.set_key(track, t, value);
        });
    }
}
