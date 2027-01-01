//! `sequencer_render`: the render queue and the render in progress.

use gpui::Context;
use pulsar_mcp::{Annotations, McpToolRegistration};
use sequencer_format::{Quality, RenderEntry};
use serde_json::{json, Value as Json};

use super::{flag, need, number, on_editor, text, tool, unknown, Call};
use crate::panel::SequencerEditor;
use crate::render as runner;

fn quality(name: &str) -> Result<Quality, String> {
    Ok(match name {
        "draft" => Quality::Draft,
        "final" => Quality::Final,
        "path_traced" => Quality::PathTraced,
        other => return Err(format!("unknown `quality`: {other}")),
    })
}

fn index(args: &Json, count: usize) -> Result<usize, String> {
    let index = args
        .get("index")
        .and_then(Json::as_u64)
        .ok_or("`index` (from the list action) is required")?;
    usize::try_from(index)
        .ok()
        .filter(|&index| index < count)
        .ok_or_else(|| format!("there is no entry {index}"))
}

fn whole(args: &Json, name: &str) -> Option<u32> {
    number(args, name).map(|n| n.clamp(0.0, f64::from(u32::MAX)).round() as u32)
}

/// The entry arguments that are given, onto `entry`; the quality first, as it
/// sets the size and samples.
pub(super) fn apply_fields(entry: &mut RenderEntry, args: &Json) -> Result<(), String> {
    if let Some(name) = text(args, "quality") {
        entry.set_quality(quality(name)?);
    }
    if let Some(output) = text(args, "output") {
        entry.output = output.replace('\\', "/");
    }
    for (name, field) in [
        ("width", &mut entry.width),
        ("height", &mut entry.height),
        ("fps", &mut entry.fps),
        ("samples", &mut entry.samples),
        ("paths_per_pixel", &mut entry.paths_per_pixel),
    ] {
        if let Some(value) = whole(args, name) {
            *field = value;
        }
    }
    if let Some(first) = whole(args, "first_frame") {
        entry.first_frame = first.into();
    }
    if let Some(last) = number(args, "last_frame") {
        entry.last_frame = (last >= 0.0).then_some(last as u64);
    }
    for (name, field) in [
        ("enabled", &mut entry.enabled),
        ("audio", &mut entry.audio),
        ("video", &mut entry.video),
        ("exr", &mut entry.exr),
        ("overwrite", &mut entry.overwrite),
    ] {
        if let Some(value) = flag(args, name) {
            *field = value;
        }
    }
    Ok(())
}

fn status_json() -> Json {
    let status = runner::RENDERS.status();
    json!({
        "running": status.running,
        "entry": status.entry,
        "entries": status.entries,
        "progress": status.progress,
        "step": status.line,
        "finished_folders": status.finished,
        "error": status.error,
        "cancelled": status.cancelled,
    })
}

pub(super) fn render(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    cx: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    editor.tick_render(cx);
    Ok(match need(args, "action")? {
        "list" => json!({
            "entries": editor.queue()?.entries,
            "render": status_json(),
        }),
        "add" => {
            editor.queue()?;
            // Refused before anything is queued.
            apply_fields(&mut RenderEntry::new(""), args)?;
            let added = editor.queue_this(cx)?;
            editor.edit_queue(cx, |queue| {
                apply_fields(&mut queue.entries[added], args)?;
                Ok(())
            })?;
            json!({ "index": added, "entry": editor.queue()?.entries[added] })
        }
        "set" => {
            let at = index(args, editor.queue()?.entries.len())?;
            editor.edit_queue(cx, |queue| apply_fields(&mut queue.entries[at], args))?;
            json!({ "entry": editor.queue()?.entries[at] })
        }
        "remove" => {
            let at = index(args, editor.queue()?.entries.len())?;
            editor.edit_queue(cx, |queue| {
                queue.entries.remove(at);
                Ok(())
            })?;
            json!({ "entries": editor.queue()?.entries.len() })
        }
        "start" => json!({ "rendering": editor.start_render()? }),
        "cancel" => json!({ "cancelling": runner::RENDERS.cancel() }),
        "status" => status_json(),
        other => return Err(unknown(other)),
    })
}

pub(super) fn tools(origin: &'static str) -> [McpToolRegistration; 1] {
    [tool(
        origin,
        "sequencer_render",
        "Render queue",
        "Render sequences to image sequences, WAV and MP4. The queue is the .renderqueue file beside the sequence: list, add (the open sequence), set or remove the entry at `index`. start renders the enabled entries with this program, without compiling, in a background task (the sequence must be saved); status follows it, cancel stops it. The queue has no undo: add, set and remove write the file at once. quality path_traced uses the reference path tracer (needs a Deferred pipeline).",
        schema!(
            r#""action""#,
            r#""action":{"type":"string","enum":["list","add","set","remove","start","cancel","status"],"description":"What to do."},"index":{"type":"integer","description":"Entry, from 0, for set and remove."},"quality":{"type":"string","enum":["draft","final","path_traced"],"description":"Sets size and samples; other arguments override them."},"output":{"type":"string","description":"Folder, project-relative or absolute."},"width":{"type":"integer","description":"Picture width in pixels."},"height":{"type":"integer","description":"Picture height in pixels."},"fps":{"type":"integer","description":"0: the sequence's."},"first_frame":{"type":"integer","description":"First frame to render."},"last_frame":{"type":"integer","description":"-1: to the end."},"samples":{"type":"integer","description":"Moments a frame."},"paths_per_pixel":{"type":"integer","description":"For path_traced."},"enabled":{"type":"boolean","description":"Whether start renders this entry."},"audio":{"type":"boolean","description":"Also write the sound as WAV."},"video":{"type":"boolean","description":"Also encode an MP4 (needs ffmpeg)."},"exr":{"type":"boolean","description":"Also write linear EXR frames."},"overwrite":{"type":"boolean","description":"Render finished frames again."}"#
        ),
        Annotations::DESTRUCTIVE,
        on_editor!(render),
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_given_fields_go_over_the_quality() {
        let mut entry = RenderEntry::new("a.sequence");
        apply_fields(
            &mut entry,
            &json!({"quality": "draft", "width": 640, "video": true, "last_frame": 9}),
        )
        .unwrap();
        assert_eq!((entry.width, entry.height), (640, 720));
        assert!(entry.video);
        assert_eq!(entry.last_frame, Some(9));
        assert!(apply_fields(&mut entry, &json!({"quality": "best"})).is_err());
        assert!(index(&json!({"index": 1}), 1).is_err());
    }
}
