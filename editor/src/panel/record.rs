//! Auto-key and recording.
//!
//! With auto-key on, an edit of a bound object in the level (the gizmo,
//! Details) sets its keys at the playhead. A take records the armed objects
//! while the sequence runs: a camera by flying the viewport, anything else by
//! dragging it. Neither is in the level's undo; each edit, and each take, is
//! one step of the sequence's.

use rust_i18n::t;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::*;
use sequencer_format::{unwrap_degrees, Id, Sequence, Tick, TrackData, Value, TICKS_PER_SECOND};
use sequencer_runtime::director::PropertyRef;
use ui::button::Button;
use ui::{h_flex, Selectable as _};

use super::SequencerEditor;
use crate::level;
use crate::level::record::{self, CameraWatch, Mode};

/// Seconds counted down before a take, unless asked otherwise.
const COUNTDOWN: f64 = 3.0;
/// What a reduced curve may miss a sample by: metres, degrees, scale.
const TOLERANCE: [f64; 3] = [0.005, 0.25, 0.002];

/// Disarms the recorder when the editor goes.
#[derive(Default)]
struct Owner(Option<u64>);

impl Drop for Owner {
    fn drop(&mut self) {
        if let Some(owner) = self.0 {
            record::disarm(owner);
        }
    }
}

struct Take {
    /// When the countdown ends.
    begins: Instant,
    /// The playhead the take starts at.
    from: Tick,
    /// The armed bindings, their objects, and whether each is a camera.
    objects: Vec<(Id, String, bool)>,
    /// What the objects held when the take began.
    level: BTreeMap<Id, [[f64; 3]; 3]>,
    /// By binding and transform property.
    samples: BTreeMap<(Id, usize), Vec<(Tick, Vec<f64>)>>,
    watch: CameraWatch,
}

#[derive(Default)]
pub(super) struct RecordState {
    owner: Owner,
    pub(super) auto_key: bool,
    pub(super) armed: BTreeSet<Id>,
    take: Option<Take>,
}

/// The property track of `binding`, made when there is none.
fn track_of(sequence: &mut Sequence, binding: Id, component: &str, property: &str) -> Id {
    let found = sequence.tracks.iter().find(|track| {
        track.binding == binding
            && matches!(&track.data, TrackData::Property { component: c, property: p, .. }
                if c == component && p == property)
    });
    match found {
        Some(track) => track.id,
        None => sequence.add_track(
            binding,
            TrackData::Property {
                component: component.to_owned(),
                property: property.to_owned(),
                keys: Vec::new(),
            },
        ),
    }
}

/// Lay the samples of a take into `sequence`: the properties that left the
/// level's value, reduced. The number of keys made.
fn lay(
    sequence: &mut Sequence,
    level: &BTreeMap<Id, [[f64; 3]; 3]>,
    samples: BTreeMap<(Id, usize), Vec<(Tick, Vec<f64>)>>,
) -> usize {
    let mut keys = 0;
    for ((binding, index), mut samples) in samples {
        if index == 1 {
            unwrap_degrees(&mut samples);
        }
        let held = level.get(&binding).map(|level| level[index]);
        let moved = samples.iter().any(|(_, value)| {
            held.is_none_or(|held| {
                value.iter().zip(held).any(|(v, held)| {
                    let mut off = v - held;
                    if index == 1 {
                        off -= (off / 360.0).round() * 360.0;
                    }
                    off.abs() > TOLERANCE[index]
                })
            })
        });
        if !moved {
            continue;
        }
        let (component, property) = record::property(index);
        let track = track_of(sequence, binding, component, property);
        keys += sequence
            .record_take(track, &samples, TOLERANCE[index])
            .len();
    }
    keys
}

impl SequencerEditor {
    pub(super) fn recording(&self) -> bool {
        self.record.take.is_some()
    }

    pub(super) fn set_auto_key(&mut self, on: bool) {
        self.record.auto_key = on;
        if on {
            // Keys are set over the pose the sequence gives.
            self.model.set_previewing(true);
        }
        self.model.status = if on {
            "Auto-key: edits of bound objects set keys at the playhead".into()
        } else {
            "Auto-key off".into()
        };
    }

    /// The bindings a command on "the selection" means: the objects selected
    /// on the timeline, or with tracks selected, or the level's selection.
    fn picked_bindings(&self) -> BTreeSet<Id> {
        let selection = &self.model.selection;
        let mut picked = selection.bindings.clone();
        picked.extend(
            selection
                .tracks
                .iter()
                .filter_map(|&id| Some(self.model.sequence.track(id)?.binding)),
        );
        if picked.is_empty() {
            if let Some(object) = self
                .model
                .scene()
                .and_then(|scene| level::selected(&scene.read().world))
            {
                picked.extend(
                    self.model
                        .sequence
                        .bindings
                        .iter()
                        .filter(|b| self.model.object_of(b.id) == Some(object.id.as_str()))
                        .map(|b| b.id),
                );
            }
        }
        picked
    }

    /// Arm `bindings` for recording, or disarm them when all are armed
    /// (`on`: `None`).
    pub(super) fn arm(&mut self, bindings: BTreeSet<Id>, on: Option<bool>) {
        if self.recording() {
            return;
        }
        let bound: BTreeSet<Id> = bindings
            .into_iter()
            .filter(|&id| self.model.object_of(id).is_some())
            .collect();
        if bound.is_empty() {
            self.model.status = "Select a bound object to arm".into();
            return;
        }
        let on = on.unwrap_or_else(|| !bound.is_subset(&self.record.armed));
        for id in bound {
            if on {
                self.record.armed.insert(id);
            } else {
                self.record.armed.remove(&id);
            }
        }
        self.model.status = format!("{} armed for recording", self.record.armed.len());
    }

    pub(super) fn arm_picked(&mut self) {
        let picked = self.picked_bindings();
        self.arm(picked, None);
    }

    /// Start a take after `countdown` seconds.
    pub(super) fn start_recording(&mut self, countdown: f64) -> Result<(), String> {
        if self.recording() {
            return Err("a take is already running".into());
        }
        let scene = self
            .model
            .scene()
            .ok_or("open the sequence's level for editing first")?;
        let objects: Vec<(Id, String, bool)> = {
            let held = scene.read();
            self.record
                .armed
                .iter()
                .filter_map(|&binding| {
                    let object = self.model.object_of(binding)?.to_owned();
                    level::exists(&held.world, &object).then(|| {
                        let camera = level::is_camera(&held.world, &object);
                        (binding, object, camera)
                    })
                })
                .collect()
        };
        if objects.is_empty() {
            return Err("arm an object of the level first".into());
        }
        if objects.iter().filter(|(_, _, camera)| *camera).count() > 1 {
            return Err("arm one camera at a time: it is flown with the viewport".into());
        }
        if self.model.time >= self.model.sequence.duration {
            self.model.time = 0;
        }
        self.model.playing = false;
        self.model.set_looking(false);
        self.model.set_previewing(true);
        // The preview leaves what is recorded alone.
        self.model
            .hold_out(objects.iter().map(|(binding, ..)| *binding).collect());
        self.model.pose();
        self.record.take = Some(Take {
            begins: Instant::now() + Duration::from_secs_f64(countdown.clamp(0.0, 30.0)),
            from: self.model.time,
            objects,
            level: BTreeMap::new(),
            samples: BTreeMap::new(),
            watch: CameraWatch::default(),
        });
        Ok(())
    }

    /// End the take: keep it as one undo step, or drop it.
    pub(super) fn stop_recording(&mut self, keep: bool) -> usize {
        let Some(take) = self.record.take.take() else {
            return 0;
        };
        // The level's values go back before anything is posed again.
        if let Some(owner) = self.record.owner.0 {
            record::disarm(owner);
        }
        let mut keys = 0;
        if keep && !take.samples.is_empty() {
            self.model
                .edit(|sequence| keys = lay(sequence, &take.level, take.samples));
        }
        self.model.time = take.from;
        self.model.hold_out(BTreeSet::new());
        self.model.status = if keep {
            format!("Recorded {keys} keys")
        } else {
            "Take discarded".into()
        };
        keys
    }

    fn sample(&mut self, owner: u64) {
        let Some(scene) = self.model.scene() else {
            self.stop_recording(true);
            return;
        };
        let level_path = self.model.sequence.level.clone();
        let speed = self.model.speed;
        let end = self.model.sequence.duration;
        let Some(take) = &mut self.record.take else {
            return;
        };
        record::arm(
            owner,
            Mode::Recording,
            &scene,
            take.objects.iter().map(|(_, o, _)| o.clone()).collect(),
        );
        // Asked during the countdown too, so the first sample has an answer.
        let camera = take
            .objects
            .iter()
            .any(|(_, _, camera)| *camera)
            .then(|| take.watch.poll(level_path.as_deref()))
            .flatten();
        let now = Instant::now();
        if now < take.begins {
            let left = (take.begins - now).as_secs_f64().ceil();
            self.model.status = format!("Recording in {left}");
            return;
        }
        let elapsed = (now - take.begins).as_secs_f64() * speed;
        let t = take.from + (elapsed * TICKS_PER_SECOND as f64) as Tick;
        let t = t.min(end);
        for (binding, object, is_camera) in &take.objects {
            let Some(mut held) = record::transform(&scene, object) else {
                continue;
            };
            take.level.entry(*binding).or_insert(held);
            if *is_camera {
                let Some([position, rotation]) = camera
                    .as_ref()
                    .and_then(|c| record::transform_for_camera(&scene, object, c))
                else {
                    continue;
                };
                (held[0], held[1]) = (position, rotation);
            }
            for (index, value) in held.into_iter().enumerate() {
                if *is_camera && index == 2 {
                    continue;
                }
                let samples = take.samples.entry((*binding, index)).or_default();
                if samples.last().is_none_or(|(last, _)| *last < t) {
                    samples.push((t, value.to_vec()));
                }
            }
        }
        self.model.time = t;
        self.model.status = "Recording".into();
        if t >= end {
            self.stop_recording(true);
        }
    }

    /// Set the keys auto-key took.
    fn key_changes(&mut self, changes: Vec<(PropertyRef, Value)>) {
        let found: Vec<(Id, PropertyRef, Value)> = changes
            .into_iter()
            .filter_map(|(target, value)| {
                let binding = self
                    .model
                    .sequence
                    .bindings
                    .iter()
                    .find(|b| self.model.object_of(b.id) == Some(target.object.as_str()))?;
                Some((binding.id, target, value))
            })
            .collect();
        if found.is_empty() {
            return;
        }
        let t = self.model.time;
        let mut refused = 0;
        self.model.edit(|sequence| {
            for (binding, target, value) in found {
                let track = track_of(sequence, binding, &target.component, &target.property);
                if sequence.set_key(track, t, value).is_none() {
                    refused += 1;
                }
            }
        });
        if refused > 0 {
            self.model.status = format!("Auto-key: {refused} tracks are locked");
        }
        // The level got its values back: pose over them again.
        self.model.repose();
    }

    /// Called by the editor's clock.
    pub(super) fn tick_record(&mut self, cx: &mut Context<Self>) {
        let owner = cx.entity_id().as_u64();
        self.record.owner.0 = Some(owner);
        if self.model.loading {
            return;
        }
        if self.recording() {
            self.sample(owner);
            self.model.pose();
            self.aim_program();
            cx.notify();
            return;
        }
        let scene = (self.record.auto_key && self.model.previewing)
            .then(|| self.model.scene())
            .flatten();
        let Some(scene) = scene else {
            record::disarm(owner);
            return;
        };
        let objects = self
            .model
            .sequence
            .bindings
            .iter()
            .filter_map(|b| self.model.object_of(b.id).map(str::to_owned))
            .collect();
        record::arm(owner, Mode::AutoKey, &scene, objects);
        let changes = record::drain(owner);
        if !changes.is_empty() {
            self.key_changes(changes);
            self.model.pose();
            cx.notify();
        }
    }

    /// The transport bar's auto-key, arm and record buttons.
    pub(super) fn record_buttons(&self, cx: &mut Context<Self>) -> Div {
        let recording = self.recording();
        h_flex()
            .gap_1()
            .child(
                self.command(
                    Button::new("seq-auto-key").label(t!("Record.AutoKey")),
                    t!("Record.AutoKeyTip"),
                    cx,
                    |this, _| this.set_auto_key(!this.record.auto_key),
                )
                .selected(self.record.auto_key),
            )
            .child(self.command(
                Button::new("seq-arm").label(format!("Arm ({})", self.record.armed.len())),
                t!("Record.ArmTip"),
                cx,
                |this, _| this.arm_picked(),
            ))
            .child(
                self.command(
                    Button::new("seq-record").label(if recording {
                        t!("Record.Stop")
                    } else {
                        t!("Record.Record")
                    }),
                    t!("Record.RecordTip"),
                    cx,
                    |this, _| {
                        if this.recording() {
                            this.stop_recording(true);
                        } else if let Err(error) = this.start_recording(COUNTDOWN) {
                            this.model.status = error;
                        }
                    },
                )
                .selected(recording),
            )
            .when(recording, |row| {
                row.child(self.command(
                    Button::new("seq-record-discard").label(t!("Record.Discard")),
                    t!("Record.DiscardTip"),
                    cx,
                    |this, _| {
                        this.stop_recording(false);
                    },
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use sequencer_format::{evaluate, Target};

    use super::*;

    #[::core::prelude::v1::test]
    fn a_take_keys_what_moved_and_nothing_else() {
        let mut sequence = Sequence::new("s");
        let binding = sequence.add_binding("A", Target::Object("a".into()));
        let level = BTreeMap::from([(binding, [[0.0; 3], [0.0; 3], [1.0; 3]])]);
        let along = |x: f64| vec![x, 0.0, 0.0];
        let samples = BTreeMap::from([
            (
                (binding, 0),
                (0..=10).map(|i| (i * 100, along(i as f64))).collect(),
            ),
            (
                (binding, 2),
                (0..=10).map(|i| (i * 100, vec![1.0; 3])).collect(),
            ),
        ]);
        assert_eq!(lay(&mut sequence, &level, samples), 2);
        assert_eq!(sequence.tracks.len(), 1);
        let TrackData::Property { keys, .. } = &sequence.tracks[0].data else {
            panic!("property");
        };
        assert_eq!(evaluate(keys, 500), Some(Value::Vector(along(5.0))));
    }
}
