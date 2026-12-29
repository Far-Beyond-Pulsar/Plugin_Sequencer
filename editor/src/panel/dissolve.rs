//! Dissolves on the cuts lane: a ramp over the start of the shot and the
//! handle at its end that is dragged to set the length. A plain cut keeps its
//! handle just after the cut line, in the lower part of the lane.

use gpui::*;
use sequencer_format::{Sequence, Tick};

use crate::layout::{View, CUTS_HEIGHT, RULER_HEIGHT, STRIP_HEIGHT};
use crate::model::Model;
use ui_gpu_canvas::DrawList;

/// The handle's offset right of the dissolve's end, clear of the cut line.
const OFFSET: f32 = 7.0;
/// Half the handle's width, and its height.
const HALF: f32 = 4.0;
/// The top of the handle's strip, from the top of the lanes.
const TOP: f32 = RULER_HEIGHT + STRIP_HEIGHT + CUTS_HEIGHT - 11.0;

fn handle_x(sequence: &Sequence, view: View, index: usize) -> f32 {
    view.x(sequence.shots[index].start + sequence.dissolve_length(index)) + OFFSET
}

/// The shot whose dissolve handle is at `(x, y)` in the lanes. The first
/// shot's dissolve is from the view before the sequence.
pub(super) fn handle_at(sequence: &Sequence, view: View, x: f32, y: f32) -> Option<usize> {
    if !(TOP..RULER_HEIGHT + STRIP_HEIGHT + CUTS_HEIGHT).contains(&y) {
        return None;
    }
    (0..sequence.shots.len())
        .rev()
        .find(|&i| (handle_x(sequence, view, i) - x).abs() <= HALF + 1.0)
}

/// Drag the handle of shot `index` to the time `t` under the pointer.
pub(super) fn drag(model: &mut Model, view: View, index: usize, t: Tick) {
    let Some(shot) = model.sequence.shots.get(index) else {
        return;
    };
    let (id, start) = (shot.id, shot.start);
    let offset = view.tick(OFFSET) - view.tick(0.0);
    let mut length = t - offset - start;
    if model.snap {
        length = model.sequence.snap(length);
    }
    let mut changed = Sequence::clone(&model.sequence);
    changed.set_dissolve(id, length);
    if changed != *model.sequence {
        model.sequence = std::sync::Arc::new(changed);
        model.changed();
    }
}

/// The ramps and handles, over the painted cuts.
pub(super) fn paint(
    list: &mut DrawList,
    sequence: &Sequence,
    view: View,
    color: Hsla,
    (ox, oy): (f32, f32),
) {
    let top = oy + RULER_HEIGHT + STRIP_HEIGHT;
    for index in 0..sequence.shots.len() {
        let length = sequence.dissolve_length(index);
        if length > 0 {
            let left = view.x(sequence.shots[index].start);
            let width = view.x(sequence.shots[index].start + length) - left;
            // A stepped ramp: the incoming camera coming up.
            const STEPS: usize = 12;
            let step = width / STEPS as f32;
            for i in 0..STEPS {
                let height = (CUTS_HEIGHT - 8.0) * (1.0 - (i as f32 + 0.5) / STEPS as f32);
                list.fill_rect(
                    ox + left + i as f32 * step,
                    top + 4.0,
                    step,
                    height,
                    color.opacity(0.35),
                );
            }
        }
        list.fill_rect(
            ox + handle_x(sequence, view, index) - HALF,
            oy + TOP + 1.0,
            2.0 * HALF,
            9.0,
            color.opacity(if length > 0 { 1.0 } else { 0.5 }),
        );
    }
}
