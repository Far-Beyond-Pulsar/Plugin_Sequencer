//! `sequencer_world` and `sequencer_curve`, and what the other tools say and
//! set of the same features.

use gpui::Context;
use pulsar_mcp::{Annotations, McpToolRegistration};
use sequencer_format::{
    slope_at, BlendCurve, Interp, PlaySettings, Side, TrackData, Value, WorldTrack, WORLD_BINDING,
};
use serde_json::{json, Value as Json};

use super::part::{self, PART};
use super::{
    at, describe_track, flag, id, ids, keys_of, need, number, on_editor, seconds, select_only,
    text, tool, track, unknown, Call, Part,
};
use crate::curve_view::AxisLock;
use crate::panel::SequencerEditor;
use crate::selection::Selection;

/// The interpolation a tool argument names.
pub(super) fn interp(name: &str) -> Result<Interp, String> {
    Ok(match name {
        "auto" => Interp::Auto,
        "user" => Interp::User,
        "break" => Interp::Break,
        "ease" => Interp::Ease,
        "linear" => Interp::Linear,
        "step" | "constant" => Interp::Step,
        other => return Err(format!("unknown `interp`: {other}")),
    })
}

fn curve_name(curve: BlendCurve) -> &'static str {
    match curve {
        BlendCurve::Linear => "linear",
        BlendCurve::EaseIn => "ease_in",
        BlendCurve::EaseOut => "ease_out",
        BlendCurve::EaseInOut => "ease_in_out",
    }
}

/// What `sequencer_inspect` adds to its answer.
pub(super) fn describe(editor: &SequencerEditor, out: &mut Json, keys: bool, part: &mut Part) {
    let sequence = &editor.model.sequence;
    let settings = &sequence.settings;
    out["settings"]["lock_input"] = json!(settings.lock_input);
    out["settings"]["hide_hud"] = json!(settings.hide_hud);
    out["settings"]["skip_action"] = json!(settings.skip_action);
    out["settings"]["blend_in"] = json!(settings.blend_in);
    out["settings"]["blend_out"] = json!(settings.blend_out);
    out["settings"]["blend_curve"] = json!(curve_name(settings.blend_curve));
    // Named tracks include the clip and subtitle tracks of no object, which the
    // whole answer leaves out.
    let tracks: Vec<sequencer_format::Id> = if part.names_tracks() {
        sequence
            .tracks
            .iter()
            .filter(|t| t.binding == WORLD_BINDING && part.shows(t))
            .map(|t| t.id)
            .collect()
    } else {
        WorldTrack::ALL
            .into_iter()
            .filter_map(|kind| sequence.world_track(kind))
            .filter(|&id| sequence.track(id).is_some_and(|t| part.shows(t)))
            .collect()
    };
    out["world_tracks"] = tracks
        .into_iter()
        .filter_map(|id| describe_track(sequence, id, keys, part))
        .collect();
}

/// The staging and blend arguments of `sequencer_settings`; checked before
/// any of them is applied.
pub(super) fn settings_change(args: &Json) -> Result<impl FnOnce(&mut PlaySettings), String> {
    let lock_input = flag(args, "lock_input");
    let hide_hud = flag(args, "hide_hud");
    let skip_action = args
        .get("skip_action")
        .and_then(Json::as_str)
        .map(str::to_owned);
    let seconds = |name: &str| match number(args, name) {
        Some(s) if !(0.0..=60.0).contains(&s) => Err(format!("`{name}` is 0 to 60 seconds")),
        s => Ok(s),
    };
    let (blend_in, blend_out) = (seconds("blend_in")?, seconds("blend_out")?);
    let curve = match text(args, "blend_curve") {
        Some(wanted) => Some(
            BlendCurve::ALL
                .into_iter()
                .find(|c| curve_name(*c) == wanted)
                .ok_or_else(|| format!("unknown `blend_curve`: {wanted}"))?,
        ),
        None => None,
    };
    Ok(move |s: &mut PlaySettings| {
        s.lock_input = lock_input.unwrap_or(s.lock_input);
        s.hide_hud = hide_hud.unwrap_or(s.hide_hud);
        if let Some(action) = skip_action {
            s.skip_action = action;
        }
        s.blend_in = blend_in.unwrap_or(s.blend_in);
        s.blend_out = blend_out.unwrap_or(s.blend_out);
        s.blend_curve = curve.unwrap_or(s.blend_curve);
    })
}

pub(super) fn world(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    let kind = need(args, "kind")?;
    let kind = WorldTrack::of(kind).ok_or_else(|| format!("unknown `kind`: {kind}"))?;
    match need(args, "action")? {
        "add" => {
            let track = editor.add_world(kind);
            Ok(json!({ "track": track }))
        }
        "set" => {
            let value = match kind {
                WorldTrack::Fade => {
                    let color = match args.get("color") {
                        Some(c) => Value::from_json(c)
                            .filter(|v| v.channels().len() == 3)
                            .ok_or("`color` is three linear numbers, 0 to 1")?,
                        None => Value::Vector(vec![0.0; 3]),
                    };
                    let weight = number(args, "weight").ok_or("`weight` (0 to 1) is required")?;
                    let mut channels = color.channels().to_vec();
                    channels.push(weight);
                    Value::Vector(channels.into_iter().map(|v| v.clamp(0.0, 1.0)).collect())
                }
                WorldTrack::TimeDilation => {
                    let factor = number(args, "factor").ok_or("`factor` is required")?;
                    let (low, high) = sequencer_format::DILATION_RANGE;
                    Value::Number(factor.clamp(f64::from(low), f64::from(high)))
                }
            };
            let t = at(editor, args);
            let mut made = None;
            editor.model.edit(|s| {
                let track = s.add_world_track(kind);
                made = s.set_key(track, t, value).map(|key| (track, key));
            });
            let (track, key) = made.ok_or("the track is locked")?;
            Ok(json!({ "track": track, "key": key }))
        }
        "remove" => {
            let track = editor
                .model
                .sequence
                .world_track(kind)
                .ok_or("the sequence has no such track")?;
            editor.model.edit(|s| s.remove_track(track));
            Ok(json!({}))
        }
        action => Err(unknown(action)),
    }
}

/// The keys of a property track with the slopes the curve uses, [`PART`] of
/// them from `offset` on.
fn curve_keys(
    editor: &SequencerEditor,
    track: sequencer_format::Id,
    offset: usize,
) -> Result<Json, String> {
    let Some(TrackData::Property { keys, .. }) =
        editor.model.sequence.track(track).map(|t| &t.data)
    else {
        return Err("an event track has no curve".into());
    };
    let slopes = |i: usize, side| -> Vec<f64> {
        (0..keys[i].value.channels().len())
            .map(|c| slope_at(keys, i, c, side))
            .collect()
    };
    let all = keys.len();
    let listed: Vec<Json> = keys
        .iter()
        .enumerate()
        .skip(offset)
        .take(PART)
        .map(|(i, k)| {
            json!({
                "id": k.id,
                "time": seconds(k.t),
                "value": k.value.to_json(),
                "interp": format!("{:?}", k.interp),
                "arrive": slopes(i, Side::Arrive),
                "leave": slopes(i, Side::Leave),
            })
        })
        .collect();
    let mut out = json!({ "keys": listed });
    if listed.len() < all {
        out["key_count"] = json!(all);
    }
    if offset.saturating_add(PART) < all {
        out["next_offset"] = json!(offset + PART);
    }
    Ok(out)
}

pub(super) fn curve(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    match need(args, "action")? {
        "keys" => {
            let track = track(editor, args, "track")?;
            curve_keys(editor, track, part::offset(args)?)
        }
        "mode" => {
            let keys = keys_of(editor, args)?;
            let mode = interp(need(args, "interp")?)?;
            editor.model.edit(|s| s.set_interp(&keys, mode));
            Ok(json!({}))
        }
        "tangent" => {
            let key = id(args, "id")?;
            let channel = args.get("channel").and_then(Json::as_u64).unwrap_or(0) as usize;
            let side = match need(args, "side")? {
                "arrive" => Side::Arrive,
                "leave" => Side::Leave,
                other => return Err(format!("unknown `side`: {other}")),
            };
            let slope = number(args, "slope").ok_or("`slope` (units a second) is required")?;
            let mut done = false;
            editor
                .model
                .edit(|s| done = s.set_tangent(key, channel, side, slope));
            if !done {
                return Err("no such key and channel on an unlocked track".into());
            }
            Ok(json!({}))
        }
        "frame" => {
            if let Some(wanted) = ids(args, "tracks") {
                select_only(
                    editor,
                    Selection {
                        tracks: wanted,
                        ..Selection::default()
                    },
                );
            }
            let view = editor.frame_curves();
            Ok(json!({
                "tracks": editor.curve_tracks(),
                "from": seconds(view.tick(0.0)),
                "top": view.top,
            }))
        }
        "axis_lock" => {
            editor.curves.lock = match need(args, "lock")? {
                "free" => AxisLock::Free,
                "time" => AxisLock::Time,
                "value" => AxisLock::Value,
                other => return Err(format!("unknown `lock`: {other}")),
            };
            Ok(json!({}))
        }
        action => Err(unknown(action)),
    }
}

pub(super) fn tools(origin: &'static str) -> [McpToolRegistration; 2] {
    [
        tool(
            origin,
            "sequencer_world",
            "Fade and time dilation tracks",
            "Tracks of the world, bound to no object. add one (keyed at the playhead with no effect), set a key (fade: `weight` 0 to 1 and linear `color`; time_dilation: `factor`), remove. Their keys also take sequencer_key and sequencer_curve.",
            schema!(
                r#""action","kind""#,
                r#""action":{"type":"string","enum":["add","set","remove"],"description":"What to do."},"kind":{"type":"string","enum":["fade","time_dilation"],"description":"Which track."},"time":{"type":"number","description":"Seconds; default the playhead."},"weight":{"type":"number","description":"Fade weight, 0 to 1."},"color":{"type":"array","items":{"type":"number"},"description":"Fade colour, linear RGB; default black."},"factor":{"type":"number","description":"Speed of game time, 1 normal."}"#
            ),
            Annotations::DESTRUCTIVE,
            on_editor!(world),
        ),
        tool(
            origin,
            "sequencer_curve",
            "Curves and tangents",
            "The curve editor: keys (of a `track`, with their slopes; at most 500 in one answer, from `offset`, and `next_offset` when there are more), mode (auto, user, break, linear, constant for `ids` or the selected keys), tangent (set the `slope`, in units a second, of one `side` of key `id`; an auto key becomes user), frame (select `tracks` to show and fit the view), axis_lock (which way dragged keys move). keys, frame and axis_lock make no undo step.",
            schema!(
                r#""action""#,
                r#""action":{"type":"string","enum":["keys","mode","tangent","frame","axis_lock"],"description":"What to do."},"track":{"type":"integer","description":"Track id, for keys."},"offset":{"type":"integer","description":"For keys: next_offset of the answer before."},"tracks":{"type":"array","items":{"type":"integer"},"description":"Track ids, for frame."},"ids":{"type":"array","items":{"type":"integer"},"description":"Key ids, for mode."},"id":{"type":"integer","description":"Key id, for tangent."},"interp":{"type":"string","enum":["auto","user","break","linear","constant"],"description":"The mode."},"channel":{"type":"integer","description":"Which number of a vector, from 0."},"side":{"type":"string","enum":["arrive","leave"],"description":"Which tangent."},"slope":{"type":"number","description":"Value units a second."},"lock":{"type":"string","enum":["free","time","value"],"description":"For axis_lock."}"#
            ),
            Annotations::WRITES_IDEMPOTENT,
            on_editor!(curve),
        ),
    ]
}
