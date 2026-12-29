//! Values posed over a level's own for a preview, and given back. A value
//! someone else writes while it is posed is theirs: it becomes the level's
//! own and is never overwritten by giving back.

use std::collections::BTreeMap;

use crate::Value;

/// Where posed values are read and written.
pub trait Values<K> {
    fn read(&self, key: &K) -> Option<Value>;
    fn write(&mut self, key: &K, value: &Value) -> Result<(), String>;
}

struct Held {
    /// What the level holds.
    own: Value,
    /// What the preview left there.
    posed: Value,
}

impl Held {
    fn adopt(&mut self, now: Option<Value>) {
        if let Some(now) = now.filter(|now| *now != self.posed) {
            self.own = now.clone();
            self.posed = now;
        }
    }
}

pub struct Posed<K>(BTreeMap<K, Held>);

impl<K> Default for Posed<K> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<K: Ord + Clone> Posed<K> {
    /// Hold exactly `values`, giving back what is no longer among them.
    /// Returns what could not be written.
    pub fn pose(
        &mut self,
        values: BTreeMap<K, Value>,
        level: &mut impl Values<K>,
    ) -> Vec<(K, String)> {
        let mut problems = self.give_back(|key| !values.contains_key(key), level);
        for (key, value) in values {
            let Some(now) = level.read(&key) else {
                continue;
            };
            let held = self.0.entry(key.clone()).or_insert_with(|| Held {
                own: now.clone(),
                posed: now.clone(),
            });
            held.adopt(Some(now));
            if let Err(error) = level.write(&key, &value) {
                problems.push((key.clone(), error));
            }
            // As the level stores it, so rounding is not taken for an edit.
            if let Some(stored) = level.read(&key) {
                held.posed = stored;
            }
        }
        problems
    }

    /// Put the level's own values back for the keys `of` accepts, and stop
    /// holding them.
    pub fn give_back(
        &mut self,
        of: impl Fn(&K) -> bool,
        level: &mut impl Values<K>,
    ) -> Vec<(K, String)> {
        let mut problems = Vec::new();
        self.0.retain(|key, held| {
            if !of(key) {
                return true;
            }
            held.adopt(level.read(key));
            if held.own != held.posed {
                if let Err(error) = level.write(key, &held.own) {
                    problems.push((key.clone(), error));
                }
            }
            false
        });
        problems
    }

    /// Whether any key `of` accepts is held.
    pub fn holds(&self, of: impl Fn(&K) -> bool) -> bool {
        self.0.keys().any(of)
    }

    /// Stop holding everything, writing nothing: the level was replaced.
    pub fn forget(&mut self) {
        self.0.clear();
    }
}
