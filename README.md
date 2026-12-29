# Sequencer (`pulsar.sequencer`)

Timelines (`.sequence` files) that animate component properties, call
component methods and cut between cameras.

## Using it

1. Create a `.sequence` file and open it.
2. Add objects with **+ Object** (the level selection is offered first), or a role.
3. **+** on the object adds a property or event track. Change the object in
   the level, then press the track's diamond to key it at the playhead.
4. Number keys `1`-`9` (or **Cut**) cut to that object's camera.
5. Play it from a script with `sequence::play("path/to/file.sequence")`, or
   add a `SequencePlayerComponent` to an object to play when the level starts.

A new sequence interrupts the one playing and logs a warning, unless its
**Playback** menu marks it layered.


Ctrl+C, X, V and D copy, cut, paste (at the playhead) and duplicate; Alt-drag
copies. Ctrl+G groups objects or tracks in a folder, F2 renames, and the bars
beside several selected keys retime them. A sub-sequence clip can be moved,
trimmed, sped up and switched between takes.

A **role** is an object chosen when the sequence is played: by
`sequence::play_bound`, or by the `roles` of a `SequencePlayerComponent`. An
object that is not there yet is bound when it appears.

Scripts need not poll: `SequenceStarted`, `SequenceMarker` and `SequenceEnded`
are events of `SequencePlayerComponent`.

## MCP tools

Everything above is also a `sequencer_*` MCP tool, acting on the open editor
with the same undo history: `list`, `new`, `inspect`, `save`, `settings`,
`object`, `track`, `key`, `cut`, `marker`, `folder`, `subsequence`, `select`,
`clipboard`, `history`, `transport`, `view` and `screenshot`. Files are opened
with the editor's `editor_open_file`.

A new feature of the panel gets its tool in `editor/src/panel/mcp.rs`: a
handler that calls the same method or `model.edit` operation as the button (or
a new `action` of an existing tool), and its entry in `tools`, which the plugin
root registers.
