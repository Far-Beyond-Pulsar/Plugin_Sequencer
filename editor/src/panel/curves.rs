//! The curve editor, a dock panel of its own: the curves of the selected
//! tracks with their tangent handles. Keys are selected and edited as on the
//! timeline, and share its selection and history.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::*;
use sequencer_format::{evaluate, Id, Interp, Sequence, Side, TrackData};
use ui::button::{Button, ButtonVariants as _};
use ui::{h_flex, v_flex, ActiveTheme, PixelsExt as _, Selectable as _, Sizable as _};
use ui_gpu_canvas::{DrawList, GpuCanvas};

use super::SequencerEditor;
use crate::curve_view::{self, AxisLock, CurveHit, CurveView};
use crate::selection::{Kind, Selection};

enum CurveDrag {
    Keys {
        from: (f32, f32),
        channel: usize,
        before: Arc<Sequence>,
        ids: BTreeSet<Id>,
    },
    Tangent {
        key: Id,
        channel: usize,
        side: Side,
        /// Where the key is.
        at: (f32, f32),
        before: Arc<Sequence>,
    },
    Box {
        from: (f32, f32),
        to: (f32, f32),
        held: Arc<Selection>,
    },
    Pan {
        last: (f32, f32),
    },
}

/// What the panel keeps between frames.
#[derive(Default)]
pub(super) struct Curves {
    /// `None` until framed.
    pub(super) view: Option<CurveView>,
    /// The tracks shown.
    tracks: Vec<Id>,
    pub(super) lock: AxisLock,
    drag: Option<CurveDrag>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    canvas: Rc<RefCell<GpuCanvas>>,
}

impl Curves {
    /// Drop a drag without touching the history; the caller commits.
    pub(super) fn end_drag(&mut self) {
        self.drag = None;
    }
}

fn numeric(sequence: &Sequence, id: Id) -> bool {
    matches!(sequence.track(id).map(|t| &t.data), Some(TrackData::Property { keys, .. })
        if keys.iter().any(|k| !k.value.channels().is_empty()))
}

fn channel_color(channel: usize) -> Hsla {
    rgb([0xe4574f, 0x57c267, 0x5b8cf0, 0xe8c84f][channel % 4]).into()
}

#[derive(Clone, Copy)]
struct Colors {
    background: Hsla,
    grid: Hsla,
    muted: Hsla,
    foreground: Hsla,
    selected: Hsla,
    info: Hsla,
}

/// What one draw of the curves reads.
struct Drawing {
    colors: Colors,
    sequence: Arc<Sequence>,
    tracks: Vec<Id>,
    view: CurveView,
    selected: BTreeSet<Id>,
    time: sequencer_format::Tick,
    selection_box: Option<((f32, f32), (f32, f32))>,
}

/// A grid step of 1, 2 or 5 times a power of ten, at least `pixels` apart.
fn step(scale: f64, pixels: f64) -> f64 {
    let least = pixels / scale.max(1e-12);
    let power = 10f64.powf(least.log10().floor());
    [1.0, 2.0, 5.0, 10.0]
        .map(|m| m * power)
        .into_iter()
        .find(|s| *s >= least)
        .unwrap_or(10.0 * power)
}

fn paint(list: &mut DrawList, d: &Drawing, bounds: Bounds<Pixels>) {
    let c = d.colors;
    let (ox, oy) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
    let (w, h) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
    let view = d.view;
    list.fill_rect(ox, oy, w, h, c.background);

    let second = sequencer_format::TICKS_PER_SECOND as f64;
    let across = step(view.x_scale * second, 70.0);
    let mut t = (view.start / second / across).floor() * across;
    while view.x((t * second) as i64) <= w {
        let x = view.x((t * second) as i64);
        if x >= 0.0 {
            list.fill_rect(ox + x, oy, 1.0, h, c.grid);
            list.text(
                &d.sequence.timecode((t * second) as i64),
                ox + x + 3.0,
                oy + h - 16.0,
                c.muted,
                false,
            );
        }
        t += across;
    }
    let up = step(view.y_scale, 40.0);
    let mut v = (view.value(h) / up).floor() * up;
    while view.y(v) >= 0.0 {
        let y = view.y(v);
        if y <= h {
            let strength = if v.abs() < up * 0.5 { 2.0 } else { 1.0 };
            list.fill_rect(ox, oy + y, w, strength, c.grid);
            let label = format!("{:.*}", usize::from(up < 1.0) * 2, v);
            list.text(&label, ox + 3.0, oy + y - 14.0, c.muted, false);
        }
        v += up;
    }

    for &id in &d.tracks {
        let Some(keys) = curve_view::keys(&d.sequence, id) else {
            continue;
        };
        let Some(first) = keys.first() else {
            continue;
        };
        let samples = (w / 3.0).ceil().max(1.0) as usize;
        for channel in 0..first.value.channels().len() {
            let mut from: Option<(f32, f32)> = None;
            for i in 0..=samples {
                let x = (i as f32 * 3.0).min(w);
                let t = view.tick(x);
                let Some(&value) = evaluate(keys, t)
                    .as_ref()
                    .and_then(|v| v.channels().get(channel))
                else {
                    break;
                };
                let at = (ox + x, oy + view.y(value));
                if let Some(from) = from {
                    // Beyond the keys the value only holds.
                    let held = t < first.t || keys.last().is_some_and(|k| t > k.t);
                    let color = channel_color(channel).opacity(if held { 0.4 } else { 1.0 });
                    list.segment(from, at, 1.6, color);
                }
                from = Some(at);
            }
        }
    }

    for handle in curve_view::handles(&d.sequence, &d.tracks, view, &d.selected) {
        let at = |(x, y): (f32, f32)| (ox + x, oy + y);
        list.segment(
            at(handle.from),
            at(handle.to),
            1.0,
            c.foreground.opacity(0.7),
        );
        let (x, y) = at(handle.to);
        list.fill_rect(x - 3.0, y - 3.0, 6.0, 6.0, c.foreground);
    }
    for (id, channel, t, v) in curve_view::points(&d.sequence, &d.tracks) {
        let color = if d.selected.contains(&id) {
            c.selected
        } else {
            channel_color(channel)
        };
        list.diamond(ox + view.x(t), oy + view.y(v), 5.0, 5.0, color);
    }

    list.fill_rect(ox + view.x(d.time), oy, 1.5, h, c.selected.opacity(0.8));
    if let Some(((x0, y0), (x1, y1))) = d.selection_box {
        let (x, y) = (ox + x0.min(x1), oy + y0.min(y1));
        list.fill_rect(x, y, (x1 - x0).abs(), (y1 - y0).abs(), c.info.opacity(0.15));
    }
}

impl SequencerEditor {
    /// Show the tracks of the selection; keys clicked here narrow it, which
    /// keeps what is shown.
    pub(super) fn follow_curve_tracks(&mut self) {
        let sequence = &self.model.sequence;
        let selection = &self.model.selection;
        let touched: Vec<Id> = selection
            .tracks_touched(sequence)
            .into_iter()
            .filter(|id| numeric(sequence, *id))
            .collect();
        let shown = &mut self.curves.tracks;
        let before = shown.clone();
        shown.retain(|id| numeric(sequence, *id));
        let narrowed = selection.tracks.is_empty() && touched.iter().all(|id| shown.contains(id));
        if !touched.is_empty() && !narrowed {
            *shown = touched;
        }
        if shown.is_empty() {
            shown.extend(
                sequence
                    .tracks
                    .iter()
                    .map(|t| t.id)
                    .filter(|id| self.rows.curves.contains(id) && numeric(sequence, *id)),
            );
        }
        if *shown != before {
            self.curves.view = None;
        }
    }

    pub(super) fn curve_tracks(&self) -> &[Id] {
        &self.curves.tracks
    }

    /// Fit the selected keys, or every key shown, in the panel.
    pub(super) fn frame_curves(&mut self) -> CurveView {
        self.follow_curve_tracks();
        let size = self.curves.bounds.get().size;
        let (w, h) = (size.width.as_f32(), size.height.as_f32());
        let points = curve_view::framed(
            &self.model.sequence,
            &self.curves.tracks,
            &self.model.selection.keys,
        );
        let view = CurveView::frame(points.into_iter(), w, h);
        // Not kept until the panel has a size.
        if w > 1.0 {
            self.curves.view = Some(view);
        }
        view
    }

    fn curve_view(&mut self) -> CurveView {
        match self.curves.view {
            Some(view) => view,
            None => self.frame_curves(),
        }
    }

    fn curve_local(&self, position: Point<Pixels>) -> (f32, f32) {
        let origin = self.curves.bounds.get().origin;
        (
            (position.x - origin.x).as_f32(),
            (position.y - origin.y).as_f32(),
        )
    }

    fn curve_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.end_drag();
        let at = self.curve_local(event.position);
        if event.button == MouseButton::Middle || event.modifiers.alt {
            self.curves.drag = Some(CurveDrag::Pan { last: at });
            return;
        }
        let view = self.curve_view();
        let extend = event.modifiers.shift;
        let found = curve_view::hit(
            &self.model.sequence,
            &self.curves.tracks,
            view,
            &self.model.selection.keys,
            at,
        );
        match found {
            CurveHit::Handle(handle) => {
                self.model.begin();
                self.curves.drag = Some(CurveDrag::Tangent {
                    key: handle.key,
                    channel: handle.channel,
                    side: handle.side,
                    at: handle.from,
                    before: self.model.sequence.clone(),
                });
            }
            CurveHit::Key(id, channel) => {
                self.model.select(|s| s.pick(Kind::Key, &[id], extend));
                self.model.begin();
                self.curves.drag = Some(CurveDrag::Keys {
                    from: at,
                    channel,
                    before: self.model.sequence.clone(),
                    ids: self.model.selection.keys.clone(),
                });
            }
            CurveHit::Empty => {
                if !extend {
                    self.model.select(|s| *s = Selection::default());
                }
                self.curves.drag = Some(CurveDrag::Box {
                    from: at,
                    to: at,
                    held: self.model.selection.clone(),
                });
            }
        }
        cx.notify();
    }

    fn curve_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.curves.drag.is_none() {
            return;
        }
        if event.pressed_button.is_none() {
            self.finish_curve_drag(cx);
            return;
        }
        let at = self.curve_local(event.position);
        let view = self.curve_view();
        let lock = self.curves.lock;
        let model = &mut self.model;
        match &mut self.curves.drag {
            Some(CurveDrag::Keys {
                from,
                channel,
                before,
                ids,
            }) => {
                let (dx, dy) = lock.apply((at.0 - from.0, at.1 - from.1), event.modifiers.shift);
                let mut delta = (f64::from(dx) / view.x_scale).round() as i64;
                if model.snap {
                    delta = before.snap(delta);
                }
                let mut moved = Sequence::clone(before);
                if delta != 0 {
                    moved.move_keys(ids, delta);
                }
                if dy != 0.0 {
                    moved.offset_keys(ids, *channel, -f64::from(dy) / view.y_scale);
                }
                if moved != *model.sequence {
                    model.sequence = Arc::new(moved);
                    model.changed();
                }
            }
            Some(CurveDrag::Tangent {
                key,
                channel,
                side,
                at: from,
                before,
            }) => {
                let slope = curve_view::slope_from(view, *side, *from, at);
                let mut moved = Sequence::clone(before);
                moved.set_tangent(*key, *channel, *side, slope);
                if moved != *model.sequence {
                    model.sequence = Arc::new(moved);
                    model.changed();
                }
            }
            Some(CurveDrag::Box { from, to, held }) => {
                *to = at;
                let found =
                    curve_view::keys_in(&model.sequence, &self.curves.tracks, view, *from, at);
                model.select(|s| {
                    s.clone_from(held);
                    s.keys.extend(found);
                });
            }
            Some(CurveDrag::Pan { last }) => {
                let mut panned = view;
                panned.pan(at.0 - last.0, at.1 - last.1);
                *last = at;
                self.curves.view = Some(panned);
            }
            None => {}
        }
        cx.notify();
    }

    fn finish_curve_drag(&mut self, cx: &mut Context<Self>) {
        self.end_drag();
        cx.notify();
    }

    fn curve_wheel(&mut self, event: &ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(20.0));
        // Shift turns a wheel sideways on some systems.
        let turned = delta.y.as_f32() + delta.x.as_f32();
        let factor = f64::from((turned * 0.005).exp());
        let (x, y) = self.curve_local(event.position);
        let mut view = self.curve_view();
        let fx = if event.modifiers.control { 1.0 } else { factor };
        let fy = if event.modifiers.shift { 1.0 } else { factor };
        view.zoom(fx, fy, x, y);
        self.curves.view = Some(view);
        cx.notify();
    }

    fn curve_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut bar = h_flex()
            .w_full()
            .flex_shrink_0()
            .gap_1()
            .p_1()
            .items_center();
        for (id, label, hint, interp) in [
            (
                "seq-curve-auto",
                "Auto",
                "Tangents from the neighbours",
                Interp::Auto,
            ),
            (
                "seq-curve-user",
                "User",
                "Your tangents, in one line",
                Interp::User,
            ),
            (
                "seq-curve-break",
                "Break",
                "Each side its own tangent",
                Interp::Break,
            ),
            (
                "seq-curve-linear",
                "Linear",
                "Straight to the next key",
                Interp::Linear,
            ),
            (
                "seq-curve-constant",
                "Constant",
                "Hold until the next key",
                Interp::Step,
            ),
        ] {
            bar = bar.child(
                Button::new(id)
                    .label(label)
                    .tooltip(hint)
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.end_drag();
                        this.set_interp(interp);
                        cx.notify();
                    })),
            );
        }
        bar = bar.child(div().flex_1());
        for (id, label, lock) in [
            ("seq-curve-free", "Free", AxisLock::Free),
            ("seq-curve-time", "Time only", AxisLock::Time),
            ("seq-curve-value", "Value only", AxisLock::Value),
        ] {
            bar = bar.child(
                Button::new(id)
                    .label(label)
                    .tooltip("Which way keys drag (Shift keeps to one)")
                    .ghost()
                    .xsmall()
                    .selected(self.curves.lock == lock)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.curves.lock = lock;
                        cx.notify();
                    })),
            );
        }
        bar.child(
            Button::new("seq-curve-frame")
                .label("Frame")
                .tooltip("Fit the selected keys, or all (F)")
                .ghost()
                .xsmall()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.frame_curves();
                    cx.notify();
                })),
        )
    }

    pub(super) fn curve_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.follow_curve_tracks();
        let surface = self.curves.canvas.borrow_mut().surface(window);
        let needs_fit = self.curves.view.is_none();
        let view = self.curve_view();
        let theme = cx.theme();
        let drawing = Drawing {
            colors: Colors {
                background: theme.background,
                grid: theme.border.opacity(0.6),
                muted: theme.muted_foreground,
                foreground: theme.foreground,
                selected: theme.warning,
                info: theme.info,
            },
            sequence: self.model.sequence.clone(),
            tracks: self.curves.tracks.clone(),
            view,
            selected: self.model.selection.keys.clone(),
            time: self.model.time,
            selection_box: match &self.curves.drag {
                Some(CurveDrag::Box { from, to, .. }) => Some((*from, *to)),
                _ => None,
            },
        };
        let empty = self.curves.tracks.is_empty();
        let muted = theme.muted_foreground;
        let gpu = self.curves.canvas.clone();
        let bounds_cell = self.curves.bounds.clone();
        let entity = cx.entity();
        let picture = canvas(
            move |bounds, _, cx| {
                let resized = bounds_cell.replace(bounds) != bounds;
                // Frame again once the size is known.
                if resized && needs_fit {
                    entity.update(cx, |_, cx| cx.notify());
                }
            },
            move |bounds, _, window, _| {
                let mut gpu = gpu.borrow_mut();
                gpu.prepare(bounds, window);
                let background = drawing.colors.background;
                let (_, complete) = gpu.draw(window, background, |list, bounds| {
                    paint(list, &drawing, bounds)
                });
                if !complete {
                    window.request_animation_frame();
                }
            },
        )
        .absolute()
        .size_full();

        v_flex().size_full().child(self.curve_toolbar(cx)).child(
            div()
                .id("seq-curves")
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, cx.listener(Self::curve_down))
                .on_mouse_down(MouseButton::Middle, cx.listener(Self::curve_down))
                .on_mouse_move(cx.listener(Self::curve_move))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.finish_curve_drag(cx)),
                )
                .on_mouse_up(
                    MouseButton::Middle,
                    cx.listener(|this, _, _, cx| this.finish_curve_drag(cx)),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.finish_curve_drag(cx)),
                )
                .on_scroll_wheel(cx.listener(Self::curve_wheel))
                .children(surface.map(|surface| wgpu_surface(surface).absolute().size_full()))
                .child(picture)
                .when(empty, |d| {
                    d.child(
                        div()
                            .p_2()
                            .text_xs()
                            .text_color(muted)
                            .child("Select a track with numbers to see its curve."),
                    )
                }),
        )
    }
}
