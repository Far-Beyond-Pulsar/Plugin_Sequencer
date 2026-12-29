//! The pointer on the lanes: picking, dragging, panning and zooming.

use std::sync::Arc;

use gpui::*;
use sequencer_format::{Id, Sequence, Tick};
use ui::PixelsExt as _;

use super::{Drag, SequencerEditor};
use crate::layout::{self, Hit, RetimeBox, View, HEAD_HEIGHT, NAV_HEIGHT};
use crate::selection::{key_ids, Kind, Selection};

impl SequencerEditor {
    // ── The timeline ────────────────────────────────────────────────────

    pub(super) fn lane_width(&self) -> f32 {
        self.bounds.get().size.width.as_f32()
    }

    pub(super) fn lane_height(&self) -> f32 {
        self.bounds.get().size.height.as_f32()
    }

    pub(super) fn view(&mut self) -> View {
        let width = self.lane_width();
        let duration = self.model.sequence.duration;
        match self.view {
            Some(view) => view,
            // Not fitted until the lanes have a size.
            None if width > 1.0 => *self.view.insert(View::fit(duration, width)),
            None => View::fit(duration, 800.0),
        }
    }

    /// A pointer position in lane pixels.
    pub(super) fn local(&self, position: Point<Pixels>) -> (f32, f32) {
        let origin = self.bounds.get().origin;
        (
            (position.x - origin.x).as_f32(),
            (position.y - origin.y).as_f32(),
        )
    }

    /// Center the view on the time under `x` of the overview strip.
    pub(super) fn pan_overview(&mut self, x: f32) {
        let width = self.lane_width().max(1.0);
        let mut view = self.view();
        let t = f64::from(x / width) * self.model.sequence.duration as f64;
        view.start = t - f64::from(width) * 0.5 / view.scale;
        self.view = Some(view);
    }

    pub(super) fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (x, y) = self.local(event.position);
        if y >= self.lane_height() - NAV_HEIGHT {
            self.pan_overview(x);
            self.drag = Some(Drag::Overview);
            cx.notify();
            return;
        }
        let view = self.view();
        let t = view.tick(x);
        let extend = event.modifiers.shift;
        if let Some((found, left)) = self
            .retime_box()
            .and_then(|found| found.hit(view, x, y, self.scroll).map(|left| (found, left)))
        {
            let (anchor, edge) = if left {
                (found.last, found.first)
            } else {
                (found.first, found.last)
            };
            self.model.begin();
            self.drag = Some(Drag::Retime {
                anchor,
                edge,
                grabbed: t,
                ids: self.model.selection.keys.clone(),
                before: self.model.sequence.clone(),
            });
            cx.notify();
            return;
        }
        if self.grab_span(event) {
            cx.notify();
            return;
        }
        if y >= HEAD_HEIGHT && self.grab_sub(event, window, cx) {
            cx.notify();
            return;
        }
        if let Some(index) = super::dissolve::handle_at(&self.model.sequence, view, x, y) {
            self.model.begin();
            self.drag = Some(Drag::Dissolve { index });
            cx.notify();
            return;
        }
        match layout::hit(&self.model.sequence, &self.rows, view, x, y, self.scroll) {
            Hit::Ruler | Hit::CutLane => {
                self.model.playing = false;
                self.model.seek(t);
                self.drag = Some(Drag::Scrub);
            }
            Hit::Cut(index) => {
                self.model.begin();
                self.drag = Some(Drag::Cut { index });
            }
            Hit::Shot(index) => {
                let shot = self.model.sequence.shots.get(index).cloned();
                if let Some(shot) = shot {
                    self.model
                        .select(|s| s.click(Kind::Section, &[shot.id], extend));
                    if event.modifiers.alt {
                        self.model.begin();
                        self.drag = Some(Drag::CopyShot {
                            grabbed: t,
                            span: (shot.start, self.model.sequence.shot_end(index)),
                            camera: shot.camera,
                            before: self.model.sequence.clone(),
                        });
                    } else {
                        self.model.seek(t);
                        self.drag = Some(Drag::Scrub);
                    }
                }
            }
            Hit::Key(id, channel) => {
                self.grab_keys(&[id], channel, t, y, extend, event.modifiers.alt)
            }
            Hit::Keys(ids) => self.grab_keys(&ids, None, t, y, extend, event.modifiers.alt),
            Hit::Row(_) | Hit::Empty => {
                if !extend {
                    self.model.select(|s| *s = Selection::default());
                }
                self.drag = Some(Drag::Box {
                    from: (x, y),
                    to: (x, y),
                    held: self.model.selection.clone(),
                });
            }
        }
        cx.notify();
    }

    /// What the retime handles stand beside.
    pub(super) fn retime_box(&self) -> Option<RetimeBox> {
        let keys = &self.model.selection.keys;
        if keys.len() < 2 {
            return None;
        }
        let lanes = layout::lanes(&self.model.sequence, &self.rows);
        RetimeBox::of(&self.model.sequence, &lanes, keys)
    }

    pub(super) fn grab_keys(
        &mut self,
        ids: &[Id],
        channel: Option<usize>,
        t: Tick,
        y: f32,
        extend: bool,
        copy: bool,
    ) {
        self.model.select(|s| s.pick(Kind::Key, ids, extend));
        self.model.begin();
        // The lane's scale as it is now; it must not move under the pointer
        // as the values change.
        let value = channel.and_then(|channel| {
            let sequence = &self.model.sequence;
            let track = sequence
                .tracks
                .iter()
                .find(|track| key_ids(&track.data).any(|k| ids.contains(&k)))?;
            let (low, high) = layout::value_range(sequence, track.id)?;
            Some((channel, y, (high - low) / f64::from(layout::CURVE_HEIGHT)))
        });
        self.drag = Some(Drag::Keys {
            grabbed: t,
            before: self.model.sequence.clone(),
            value,
            ids: self.model.selection.keys.clone(),
            copy,
        });
    }

    pub(super) fn mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag.is_none() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.finish_drag(cx);
            return;
        }
        let (x, y) = self.local(event.position);
        let view = self.view();
        let t = view.tick(x);
        if matches!(self.drag, Some(Drag::Overview)) {
            self.pan_overview(x);
            cx.notify();
            return;
        }
        if matches!(self.drag, Some(Drag::Span(_))) {
            self.drag_span(t);
            cx.notify();
            return;
        }
        if matches!(self.drag, Some(Drag::Sub { .. })) {
            self.drag_sub(t);
            cx.notify();
            return;
        }
        let model = &mut self.model;
        match &mut self.drag {
            Some(Drag::Scrub) => model.seek(t),
            Some(Drag::Cut { index }) => {
                let t = if model.snap {
                    model.sequence.snap(t)
                } else {
                    t
                };
                Arc::make_mut(&mut model.sequence).roll_cut(*index, t);
                model.changed();
            }
            Some(Drag::Keys {
                grabbed,
                before,
                value,
                ids,
                copy,
            }) => {
                let mut delta = t - *grabbed;
                if model.snap {
                    delta = before.snap(delta);
                }
                let mut moved = Sequence::clone(before);
                let keys = if *copy && delta != 0 {
                    moved.duplicate_keys(ids, delta)
                } else {
                    moved.move_keys(ids, delta);
                    ids.clone()
                };
                if let Some((channel, from, per_pixel)) = value {
                    let dv = f64::from(*from - y) * *per_pixel;
                    moved.offset_keys(&keys, *channel, dv);
                }
                if moved != *model.sequence {
                    Arc::make_mut(&mut model.selection).keys = keys;
                    model.sequence = Arc::new(moved);
                    model.changed();
                }
            }
            Some(Drag::Retime {
                anchor,
                edge,
                grabbed,
                ids,
                before,
            }) => {
                let mut moved = Sequence::clone(before);
                let to = *edge + (t - *grabbed);
                moved.retime_keys(ids, *anchor, *edge, to, model.snap);
                if moved != *model.sequence {
                    model.sequence = Arc::new(moved);
                    model.changed();
                }
            }
            Some(Drag::CopyShot {
                grabbed,
                span: (from, to),
                camera,
                before,
            }) => {
                let mut delta = t - *grabbed;
                if model.snap {
                    delta = before.snap(delta);
                }
                let mut moved = Sequence::clone(before);
                let mut made = None;
                if delta != 0 {
                    let length = *to - *from;
                    let start = (*from + delta).clamp(0, (moved.duration - length).max(0));
                    made = moved.overwrite_shots(start, start + length, *camera);
                }
                if moved != *model.sequence {
                    model.sequence = Arc::new(moved);
                    if let Some(made) = made {
                        model.select(|s| s.click(Kind::Section, &[made], false));
                    }
                    model.changed();
                }
            }
            Some(Drag::Dissolve { index }) => {
                super::dissolve::drag(model, view, *index, t);
            }
            Some(Drag::Box { from, to, held }) => {
                *to = (x, y);
                let keys =
                    layout::keys_in(&model.sequence, &self.rows, view, *from, *to, self.scroll);
                model.select(|s| {
                    s.clone_from(held);
                    s.keys.extend(keys);
                });
            }
            Some(Drag::Value {
                track,
                channel,
                x: from_x,
                from,
                per_pixel,
            }) => {
                let pointer = event.position.x.as_f32();
                let value = from.offset(*channel, f64::from(pointer - *from_x) * *per_pixel);
                let (track, t) = (*track, model.time);
                Arc::make_mut(&mut model.sequence).set_key(track, t, value);
                model.changed();
            }
            Some(Drag::Overview | Drag::Sub { .. } | Drag::Rows { .. } | Drag::Span(_)) | None => {}
        }
        cx.notify();
    }

    /// End a drag; what it edited is one undo step.
    pub(super) fn finish_drag(&mut self, cx: &mut Context<Self>) {
        self.end_drag();
        cx.notify();
    }

    pub(super) fn end_drag(&mut self) {
        self.drag = None;
        self.curves.end_drag();
        self.model.commit();
    }

    pub(super) fn scroll_rows(&mut self, by: f32) {
        let rows = layout::height(&layout::lanes(&self.model.sequence, &self.rows));
        let visible = self.lane_height() - HEAD_HEIGHT - NAV_HEIGHT;
        self.scroll = (self.scroll + by).clamp(0.0, (rows - visible).max(0.0));
    }

    pub(super) fn wheel(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta = event.delta.pixel_delta(px(20.0));
        let (dx, dy) = (delta.x.as_f32(), delta.y.as_f32());
        let (x, _) = self.local(event.position);
        let mut view = self.view();
        if event.modifiers.shift && !event.modifiers.control {
            // The track list scrolls with the rows.
            self.scroll_rows(-(dx + dy));
            cx.notify();
            return;
        }
        if event.modifiers.control {
            view.pan(-(dx + dy));
        } else {
            view.zoom(f64::from((dy * 0.005).exp()), x);
        }
        self.view = Some(view);
        // Only the lanes change.
        self.redraw_lanes(window, cx);
    }
}
