# Sequencer (`pulsar.sequencer`)

Timelines (`.sequence` files) that animate component properties, call
component methods and cut between cameras.

## Using it

1. Create a `.sequence` file and open it.
2. Select an object in the level, then **+ Selected object**.
3. **+** on the object adds a property or event track. Change the object in
   the level, then press the track's diamond to key it at the playhead.
4. Number keys `1`-`9` (or **Cut**) cut to that object's camera.
5. Play it from a script with `sequence::play("path/to/file.sequence")`, or
   add a `SequencePlayerComponent` to an object to play when the level starts.

A new sequence interrupts the one playing and logs a warning, unless its
**Playback** menu marks it layered.

