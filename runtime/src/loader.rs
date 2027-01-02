//! Sequence files read off the calling thread, so a first play never blocks on
//! the disk.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use sequencer_format::Sequence;

use crate::session::read;

/// A sequence with its sub-sequences copied in, and what was wrong with them.
pub(crate) type Loaded = Result<(Sequence, Vec<String>), String>;

/// The files asked for and those that have arrived; `None` while being read.
#[derive(Clone, Default)]
pub(crate) struct Loader(Arc<Mutex<HashMap<String, Option<Loaded>>>>);

fn load(path: &str) -> Loaded {
    let sequence = read(path).map_err(|error| format!("{path}: {error}"))?;
    Ok(sequence.flatten(&mut |sub| read(sub)))
}

impl Loader {
    fn files(&self) -> std::sync::MutexGuard<'_, HashMap<String, Option<Loaded>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Start reading `path` unless it is on its way.
    pub fn request(&self, path: &str) {
        {
            let mut files = self.files();
            if files.contains_key(path) {
                return;
            }
            files.insert(path.to_owned(), None);
        }
        let files = self.clone();
        let wanted = path.to_owned();
        let spec =
            editor_task_queue::ThreadSpec::new("sequence-load", editor_task_queue::ThreadRole::Io)
                .owner("sequencer_runtime");
        let spawned = editor_task_queue::spawn_thread(spec, move || {
            let loaded = load(&wanted);
            files.files().insert(wanted, Some(loaded));
        });
        // Without threads (the web) it is read here.
        if spawned.is_err() {
            let loaded = load(path);
            self.files().insert(path.to_owned(), Some(loaded));
        }
    }

    /// Those that arrived since the last call.
    pub fn take(&self) -> Vec<(String, Loaded)> {
        let mut files = self.files();
        #[expect(
            clippy::needless_collect,
            reason = "the files are removed from the map the filter reads"
        )]
        let done: Vec<String> = files
            .iter()
            .filter(|(_, loaded)| loaded.is_some())
            .map(|(path, _)| path.clone())
            .collect();
        done.into_iter()
            .filter_map(|path| {
                let loaded = files.remove(&path).flatten()?;
                Some((path, loaded))
            })
            .collect()
    }
}
