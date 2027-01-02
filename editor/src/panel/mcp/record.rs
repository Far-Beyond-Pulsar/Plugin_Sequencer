//! `sequencer_record`: auto-key and takes.

use gpui::Context;
use pulsar_mcp::{Annotations, McpToolRegistration};
use serde_json::{json, Value as Json};

use super::{flag, ids, need, number, on_editor, tool, unknown, Call};
use crate::panel::SequencerEditor;

pub(super) fn record(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    cx: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    // Makes this editor the recorder's before anything is armed.
    editor.tick_record(cx);
    match need(args, "action")? {
        "auto_key" => editor.set_auto_key(flag(args, "on").ok_or("`on` is required")?),
        "arm" => {
            let bindings = ids(args, "bindings").ok_or("`bindings` is required")?;
            editor.arm(bindings, Some(flag(args, "on").unwrap_or(true)));
        }
        "start" => editor.start_recording(number(args, "countdown").unwrap_or(3.0))?,
        "stop" | "discard" => {
            if !editor.recording() {
                return Err("no take is running".into());
            }
            let keep = need(args, "action")? == "stop";
            let keys = editor.stop_recording(keep);
            return Ok(json!({ "keys": keys }));
        }
        "status" => {}
        other => return Err(unknown(other)),
    }
    Ok(json!({
        "auto_key": editor.record.auto_key,
        "armed": editor.record.armed,
        "recording": editor.recording(),
    }))
}

pub(super) fn tools(origin: &'static str) -> [McpToolRegistration; 1] {
    [tool(
        origin,
        "sequencer_record",
        "Auto-key and recording",
        "auto_key (on): edits of bound objects in the level set keys at the playhead. arm `bindings` for a take, then start (after `countdown` seconds the sequence runs from the playhead and records the armed objects: a camera follows the viewport camera, anything else is sampled as it is dragged), stop, or the end of the sequence, keeps the take as one undo step, discard drops it. The other actions make none.",
        schema!(
            r#""action""#,
            r#""action":{"type":"string","enum":["auto_key","arm","start","stop","discard","status"],"description":"What to do."},"on":{"type":"boolean","description":"For auto_key and arm."},"bindings":{"type":"array","items":{"type":"integer"},"description":"Binding ids, for arm."},"countdown":{"type":"number","description":"Seconds before the take, default 3."}"#
        ),
        Annotations::DESTRUCTIVE,
        on_editor!(record),
    )]
}
