//! Bringing a file of an older version up to the current one, on its JSON,
//! before it is read as a [`Sequence`](crate::Sequence).

use serde_json::{Map, Value};

use crate::VERSION;

/// One step a version: `STEPS[n]` turns version `n + 1` into `n + 2`.
const STEPS: [fn(&mut Map<String, Value>); VERSION as usize - 1] = [from_1];

/// Version 2 only adds optional data, so a version 1 file already reads as one.
fn from_1(_: &mut Map<String, Value>) {}

pub(crate) fn upgrade(document: &mut Value) -> Result<(), String> {
    let object = document
        .as_object_mut()
        .ok_or("a sequence file holds one object")?;
    let version = object
        .get("version")
        .and_then(Value::as_u64)
        .ok_or("the sequence has no version")?;
    if version > u64::from(VERSION) {
        return Err(format!(
            "sequence version {version} is newer than this engine reads ({VERSION})"
        ));
    }
    let done = version
        .checked_sub(1)
        .ok_or("there is no sequence version 0")?;
    for step in &STEPS[done as usize..] {
        step(object);
    }
    object.insert("version".into(), VERSION.into());
    Ok(())
}
