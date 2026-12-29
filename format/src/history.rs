//! Undo and redo of a sequence, as copies of it.

use crate::Sequence;

const STEPS: usize = 200;

#[derive(Default)]
pub struct History {
    undo: Vec<Sequence>,
    redo: Vec<Sequence>,
    /// The redo steps the last checkpoint took, until its edit is known to
    /// have changed something.
    held: Vec<Sequence>,
}

impl History {
    /// Remember `now` before an edit of it.
    pub fn checkpoint(&mut self, now: &Sequence) {
        self.undo.push(now.clone());
        if self.undo.len() > STEPS {
            self.undo.remove(0);
        }
        self.held = std::mem::take(&mut self.redo);
    }

    /// Forget the last checkpoint if its edit left the sequence as it was,
    /// redo steps and all. Whether it did.
    pub fn drop_unchanged(&mut self, now: &Sequence) -> bool {
        if self.undo.last() != Some(now) {
            return false;
        }
        self.undo.pop();
        self.redo = std::mem::take(&mut self.held);
        true
    }

    /// Step `now` back; `false` with nothing to undo.
    pub fn undo(&mut self, now: &mut Sequence) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.held.clear();
        self.redo.push(std::mem::replace(now, previous));
        true
    }

    /// Step `now` forward again; `false` with nothing to redo.
    pub fn redo(&mut self, now: &mut Sequence) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        self.undo.push(std::mem::replace(now, next));
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}
