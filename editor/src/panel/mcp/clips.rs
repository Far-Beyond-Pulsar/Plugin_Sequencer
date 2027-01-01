//! `sequencer_clip` and `sequencer_subtitle`, the actions of
//! `sequencer_marker`, and what `sequencer_inspect` says of all three.

use std::collections::BTreeSet;

use gpui::Context;
use pulsar_mcp::{Annotations, McpToolRegistration};
use sequencer_format::{
    seconds_to_ticks, ChoiceOption, Id, MarkerAction, Sequence, TrackData, WORLD_BINDING,
};
use serde_json::{json, Map, Value as Json};

use super::{
    at, binding, flag, id, ids, need, number, on_editor, seconds, select_only, text, time, tool,
    track, unknown, Call, Part,
};
use crate::panel::clips::{add_asset_clip, asset_length, project_path};
use crate::panel::SequencerEditor;
use crate::selection::Selection;

/// The clips or lines of a track, for `sequencer_inspect`: those `part` lists,
/// and how many there are when that is not all of them.
pub(super) fn describe_track(data: &TrackData, out: &mut Map<String, Json>, part: &mut Part) {
    match data {
        TrackData::Clips { driver, clips } => {
            out.insert("kind".into(), json!("clips"));
            out.insert("driver".into(), json!(driver));
            let all = clips.len();
            let clips: Vec<Json> = clips
                .iter()
                .filter(|c| part.span(c.start, c.length))
                .map(|c| {
                    json!({
                        "id": c.id,
                        "time": seconds(c.start),
                        "length": seconds(c.length),
                        "offset": seconds(c.offset),
                        "asset": c.asset,
                        "rate": c.rate,
                        "looping": c.looping,
                        "ease_in": seconds(c.ease_in),
                        "ease_out": seconds(c.ease_out),
                        "params": c.params.iter()
                            .map(|(name, value)| (name.clone(), value.to_json()))
                            .collect::<Map<_, _>>(),
                    })
                })
                .collect();
            if clips.len() < all {
                out.insert("clip_count".into(), json!(all));
            }
            out.insert("clips".into(), json!(clips));
        }
        TrackData::Subtitles(lines) => {
            out.insert("kind".into(), json!("subtitles"));
            let all = lines.len();
            let lines: Vec<Json> = lines
                .iter()
                .filter(|l| part.span(l.start, l.length))
                .map(|l| {
                    json!({
                        "id": l.id,
                        "time": seconds(l.start),
                        "length": seconds(l.length),
                        "text": l.text,
                        "speaker": l.speaker,
                        "safe_area": l.safe_area,
                    })
                })
                .collect();
            if lines.len() < all {
                out.insert("line_count".into(), json!(all));
            }
            out.insert("lines".into(), json!(lines));
        }
        TrackData::Property { .. } | TrackData::Events(_) => {}
    }
}

/// The markers with their ids and branching.
pub(super) fn describe_markers(sequence: &Sequence) -> Json {
    let markers: Vec<Json> = sequence
        .markers
        .iter()
        .map(|m| {
            let mut out = json!({ "id": m.id, "time": seconds(m.t), "name": m.name });
            match &m.action {
                Some(MarkerAction::Jump { to }) => {
                    out["kind"] = json!("jump");
                    out["to"] = json!(to);
                }
                Some(MarkerAction::Loop { to }) => {
                    out["kind"] = json!("loop");
                    out["to"] = json!(to);
                }
                Some(MarkerAction::Choice { options, default }) => {
                    out["kind"] = json!("choice");
                    out["default"] = json!(default);
                    out["options"] = options
                        .iter()
                        .map(|o| json!({ "label": o.label, "to": o.to }))
                        .collect();
                }
                None => {}
            }
            out
        })
        .collect();
    json!(markers)
}

fn made(id: Id) -> Selection {
    Selection {
        sections: [id].into(),
        ..Selection::default()
    }
}

fn clip_id(editor: &SequencerEditor, args: &Json) -> Result<Id, String> {
    let id = id(args, "id")?;
    match editor.model.sequence.clip(id) {
        Some(_) => Ok(id),
        None => Err(format!("no clip {id}")),
    }
}

fn line_id(editor: &SequencerEditor, args: &Json) -> Result<Id, String> {
    let id = id(args, "id")?;
    match editor.model.sequence.subtitle(id) {
        Some(_) => Ok(id),
        None => Err(format!("no subtitle {id}")),
    }
}

/// One undoable edit that must change something.
fn change(editor: &mut SequencerEditor, edit: impl FnOnce(&mut Sequence)) -> Result<Json, String> {
    let before = editor.model.sequence.clone();
    editor.model.edit(edit);
    if editor.model.sequence == before {
        return Err("nothing changed (is the track locked?)".into());
    }
    Ok(json!({}))
}

/// The `binding` a track goes on; the sequence itself without one.
fn owner(editor: &SequencerEditor, args: &Json) -> Result<Id, String> {
    match args.get("binding").and_then(Json::as_u64) {
        Some(0) | None => Ok(WORLD_BINDING),
        Some(_) => binding(editor, args, "binding"),
    }
}

pub(super) fn clip(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    match need(args, "action")? {
        "drivers" => Ok(json!({
            "drivers": pulsar_timeline::drivers()
                .map(|d| json!({ "name": d.name, "label": d.label, "extensions": d.extensions }))
                .collect::<Vec<_>>(),
        })),
        "add_track" => {
            let name = need(args, "driver")?;
            let driver =
                pulsar_timeline::driver(name).ok_or_else(|| format!("no driver `{name}`"))?;
            let binding = owner(editor, args)?;
            let track = editor.add_span_track(binding, Some(driver.name));
            Ok(json!({ "track": track }))
        }
        "add" => {
            let asset = project_path(need(args, "path")?);
            let driver = match text(args, "driver") {
                Some(name) => pulsar_timeline::driver(name),
                None => pulsar_timeline::driver_for(&asset),
            }
            .ok_or_else(|| format!("no plugin plays `{asset}` on a timeline"))?;
            let preferred = match args.get("track") {
                Some(_) => Some(track(editor, args, "track")?),
                None => None,
            };
            let binding = match preferred.and_then(|t| editor.model.sequence.track(t)) {
                Some(found) => found.binding,
                None => owner(editor, args)?,
            };
            let start = at(editor, args);
            let length = number(args, "length").map(seconds_to_ticks);
            let mut added = None;
            editor.model.edit_selecting(|s| {
                added = add_asset_clip(s, driver, &asset, binding, preferred, start, length);
                added.map(made)
            });
            let id = added.ok_or("the clip could not be added (is the track locked?)")?;
            Ok(json!({ "id": id }))
        }
        action @ ("move" | "trim_start" | "trim_end") => {
            let clip = clip_id(editor, args)?;
            let t = time(editor, args, "time").ok_or("`time` is required")?;
            let asset = asset_length(&editor.model.sequence, clip);
            change(editor, |s| {
                let before = s.clone();
                match action {
                    "move" => s.move_span(clip, t),
                    "trim_start" => s.trim_span_start(clip, t),
                    _ => s.trim_span_end(clip, t, asset),
                }
                s.crossfade(&before);
            })
        }
        "slip" => {
            let clip = clip_id(editor, args)?;
            let by = seconds_to_ticks(number(args, "seconds").ok_or("`seconds` is required")?);
            let asset = asset_length(&editor.model.sequence, clip);
            change(editor, |s| {
                s.slip_clip(clip, by, asset);
            })
        }
        "set" => {
            let clip = clip_id(editor, args)?;
            let params = match args.get("params").and_then(Json::as_object) {
                Some(params) => Some(
                    params
                        .iter()
                        .map(|(name, value)| {
                            sequencer_format::Value::from_json(value)
                                .map(|value| (name.clone(), value))
                                .ok_or_else(|| format!("`params.{name}` is not a value"))
                        })
                        .collect::<Result<std::collections::BTreeMap<_, _>, String>>()?,
                ),
                None => None,
            };
            change(editor, |s| {
                s.edit_clip(clip, |c| {
                    if let Some(rate) = number(args, "rate") {
                        c.rate = rate;
                    }
                    if let Some(looping) = flag(args, "looping") {
                        c.looping = looping;
                    }
                    if let Some(ease) = number(args, "ease_in") {
                        c.ease_in = seconds_to_ticks(ease);
                    }
                    if let Some(ease) = number(args, "ease_out") {
                        c.ease_out = seconds_to_ticks(ease);
                    }
                    if let Some(params) = params {
                        c.params = params;
                    }
                });
            })
        }
        "split" => {
            let wanted = ids(args, "ids").unwrap_or_default();
            let t = at(editor, args);
            let new = editor.blade(&wanted, t);
            if new.is_empty() {
                return Err("nothing is under `time` to split".into());
            }
            Ok(json!({ "made": new }))
        }
        "remove" => {
            let clip = clip_id(editor, args)?;
            change(editor, |s| s.remove_spans(&BTreeSet::from([clip])))
        }
        action => Err(unknown(action)),
    }
}

pub(super) fn subtitle(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    match need(args, "action")? {
        "add_track" => {
            let track = editor.add_span_track(WORLD_BINDING, None);
            Ok(json!({ "track": track }))
        }
        "add" => {
            let line = need(args, "text")?.to_owned();
            let speaker = text(args, "speaker").unwrap_or_default().to_owned();
            let start = at(editor, args);
            let length = seconds_to_ticks(number(args, "length").unwrap_or(2.0));
            let preferred = match args.get("track") {
                Some(_) => Some(track(editor, args, "track")?),
                None => None,
            };
            let mut added = None;
            editor.model.edit_selecting(|s| {
                let found = preferred.or_else(|| {
                    s.tracks
                        .iter()
                        .find(|t| !t.locked && matches!(t.data, TrackData::Subtitles(_)))
                        .map(|t| t.id)
                });
                let on = found.unwrap_or_else(|| {
                    s.add_track(WORLD_BINDING, TrackData::Subtitles(Vec::new()))
                });
                added = s.add_subtitle(on, line, start, length);
                let id = added?;
                s.edit_subtitle(id, |l| l.speaker = speaker);
                Some(made(id))
            });
            let id = added.ok_or("the line could not be added (is it a subtitle track?)")?;
            select_only(editor, made(id));
            Ok(json!({ "id": id }))
        }
        "set" => {
            let line = line_id(editor, args)?;
            let start = time(editor, args, "time");
            let length = number(args, "length").map(seconds_to_ticks);
            change(editor, |s| {
                if let Some(start) = start {
                    s.move_span(line, start);
                }
                if let (Some(length), Some((start, _))) = (length, s.span(line)) {
                    s.trim_span_end(line, start + length, None);
                }
                s.edit_subtitle(line, |l| {
                    if let Some(new) = args.get("text").and_then(Json::as_str) {
                        l.text = new.to_owned();
                    }
                    if let Some(new) = args.get("speaker").and_then(Json::as_str) {
                        l.speaker = new.to_owned();
                    }
                    if let Some(area) = number(args, "safe_area") {
                        l.safe_area = area.clamp(0.0, 0.25) as f32;
                    }
                });
            })
        }
        "remove" => {
            let line = line_id(editor, args)?;
            change(editor, |s| s.remove_spans(&BTreeSet::from([line])))
        }
        action => Err(unknown(action)),
    }
}

/// The action a `kind` argument and its targets describe.
fn marker_action(args: &Json) -> Result<Option<MarkerAction>, String> {
    let to = || need(args, "to").map(str::to_owned);
    Ok(match need(args, "kind")? {
        "none" => None,
        "jump" => Some(MarkerAction::Jump { to: to()? }),
        "loop" => Some(MarkerAction::Loop { to: to()? }),
        "choice" => {
            let options = args
                .get("options")
                .and_then(Json::as_array)
                .ok_or("`options` is a list of {label, to}")?
                .iter()
                .map(|o| {
                    Ok(ChoiceOption {
                        label: need(o, "label")?.to_owned(),
                        to: need(o, "to")?.to_owned(),
                    })
                })
                .collect::<Result<Vec<_>, String>>()?;
            if options.is_empty() {
                return Err("a choice needs an option".into());
            }
            let default = args.get("default").and_then(Json::as_u64).unwrap_or(0) as usize;
            if default >= options.len() {
                return Err("`default` is past the last option".into());
            }
            Some(MarkerAction::Choice { options, default })
        }
        other => return Err(format!("unknown `kind`: {other}")),
    })
}

/// `sequencer_marker`: add (without `action`), set and remove.
pub(super) fn marker(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    let action = text(args, "action").unwrap_or("add");
    if action == "add" {
        if let Some(t) = time(editor, args, "time") {
            editor.model.seek(t);
        }
        match text(args, "name") {
            Some(name) => {
                let t = editor.model.time;
                editor.model.edit(|s| {
                    s.add_marker(t, name);
                });
            }
            None => editor.add_marker(),
        }
        let t = editor.model.time;
        let added = editor
            .model
            .sequence
            .markers
            .iter()
            .filter(|m| m.t == t)
            .map(|m| m.id)
            .max();
        return Ok(json!({ "id": added }));
    }
    let marker = id(args, "id")?;
    if editor.model.sequence.marker(marker).is_none() {
        return Err(format!("no marker {marker}"));
    }
    match action {
        "set" => {
            let branch = match args.get("kind") {
                Some(_) => Some(marker_action(args)?),
                None => None,
            };
            let t = time(editor, args, "time");
            change(editor, |s| {
                if let Some(name) = text(args, "name") {
                    s.rename_marker(marker, name);
                }
                if let Some(t) = t {
                    s.move_marker(marker, t);
                }
                if let Some(branch) = branch {
                    s.set_marker_action(marker, branch);
                }
            })
        }
        "remove" => change(editor, |s| s.remove_markers(&BTreeSet::from([marker]))),
        other => Err(unknown(other)),
    }
}

pub(super) fn tools(origin: &'static str) -> Vec<McpToolRegistration> {
    vec![
        tool(
            origin,
            "sequencer_clip",
            "Edit clips (sound, animation, effects)",
            "drivers lists what can be on clips. add_track (of a driver), add (an asset file at `time`), move, trim_start, trim_end, slip (the content inside the clip), set (rate, looping, eases, params), split (the blade, at `time`; `ids` or all under it), remove. Clips that overlap crossfade.",
            schema!(
                r#""action""#,
                r#""action":{"type":"string","enum":["drivers","add_track","add","move","trim_start","trim_end","slip","set","split","remove"],"description":"What to do."},"id":{"type":"integer","description":"Clip id."},"ids":{"type":"array","items":{"type":"integer"},"description":"Clips to split; all under `time` without it."},"driver":{"type":"string","description":"A driver name from drivers."},"path":{"type":"string","description":"Asset file, project relative."},"track":{"type":"integer","description":"Track to add to."},"binding":{"type":"integer","description":"Object or role of a new track; omit for the sequence."},"time":{"type":"number","description":"Seconds."},"length":{"type":"number","description":"Seconds; default the asset's."},"seconds":{"type":"number","description":"How far to slip."},"rate":{"type":"number","description":"Playback rate of the clip."},"looping":{"type":"boolean","description":"Whether the content repeats to fill the clip."},"ease_in":{"type":"number","description":"Seconds."},"ease_out":{"type":"number","description":"Seconds."},"params":{"type":"object","description":"Named values kept on the clip."}"#
            ),
            Annotations::WRITES,
            on_editor!(clip),
        ),
        tool(
            origin,
            "sequencer_subtitle",
            "Edit subtitles",
            "add_track, add (text, speaker, time, length), set, remove. In a game a line is on screen while the playhead is over it.",
            schema!(
                r#""action""#,
                r#""action":{"type":"string","enum":["add_track","add","set","remove"],"description":"What to do."},"id":{"type":"integer","description":"Subtitle id."},"track":{"type":"integer","description":"Subtitle track to add to."},"text":{"type":"string","description":"The line shown."},"speaker":{"type":"string","description":"Who says it."},"time":{"type":"number","description":"Seconds."},"length":{"type":"number","description":"Seconds; default 2."},"safe_area":{"type":"number","description":"Fraction of the screen kept clear, 0 to 0.25."}"#
            ),
            Annotations::WRITES,
            on_editor!(subtitle),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use sequencer_format::MarkerAction;
    use serde_json::json;

    use super::*;

    #[test]
    fn a_marker_action_is_read_from_its_arguments() {
        let choice = marker_action(&json!({
            "kind": "choice",
            "options": [{ "label": "Stay", "to": "a" }],
        }))
        .unwrap();
        assert!(matches!(
            choice,
            Some(MarkerAction::Choice { default: 0, .. })
        ));
        assert_eq!(marker_action(&json!({ "kind": "none" })).unwrap(), None);
        assert!(marker_action(&json!({ "kind": "jump" })).is_err());
        assert!(marker_action(&json!({ "kind": "choice", "options": [] })).is_err());
    }
}
