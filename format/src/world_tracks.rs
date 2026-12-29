//! Tracks of the world rather than of an object: the fade to a colour and time
//! dilation. They are property tracks on the reserved binding
//! [`WORLD_BINDING`], which no object has, so keys, curves and every key edit
//! work on them as on any other.

use crate::{evaluate, Id, Sequence, Tick, TrackData, Value};

/// The binding of world tracks. Ids are given from 1.
pub const WORLD_BINDING: Id = 0;
/// The component name of world tracks.
pub const WORLD: &str = "World";

/// The slowest and fastest a time dilation track asks for.
pub const DILATION_RANGE: (f32, f32) = (0.01, 100.0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldTrack {
    /// Four numbers: red, green, blue (linear) and weight.
    Fade,
    /// One number: the factor game time runs at.
    TimeDilation,
}

impl WorldTrack {
    pub const ALL: [WorldTrack; 2] = [Self::Fade, Self::TimeDilation];

    pub fn property(self) -> &'static str {
        match self {
            Self::Fade => "fade",
            Self::TimeDilation => "time_dilation",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fade => "Fade",
            Self::TimeDilation => "Time dilation",
        }
    }

    pub fn of(property: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|w| w.property() == property)
    }

    /// The value that changes nothing.
    pub fn neutral(self) -> Value {
        match self {
            Self::Fade => Value::Vector(vec![0.0, 0.0, 0.0, 0.0]),
            Self::TimeDilation => Value::Number(1.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fade {
    pub color: [f32; 3],
    pub weight: f32,
}

/// The colour and weight a fade value says; `None` for another shape.
pub fn fade_of(value: &Value) -> Option<Fade> {
    let &[r, g, b, weight] = value.channels() else {
        return None;
    };
    let unit = |v: f64| {
        if v.is_finite() {
            v.clamp(0.0, 1.0) as f32
        } else {
            0.0
        }
    };
    Some(Fade {
        color: [unit(r), unit(g), unit(b)],
        weight: unit(weight),
    })
}

/// The factor a time dilation value says.
pub fn dilation_of(value: &Value) -> Option<f32> {
    let &[factor] = value.channels() else {
        return None;
    };
    factor
        .is_finite()
        .then(|| (factor as f32).clamp(DILATION_RANGE.0, DILATION_RANGE.1))
}

impl Sequence {
    pub fn world_track(&self, kind: WorldTrack) -> Option<Id> {
        self.tracks
            .iter()
            .find(|t| {
                t.binding == WORLD_BINDING
                    && matches!(&t.data, TrackData::Property { property, .. }
                        if property == kind.property())
            })
            .map(|t| t.id)
    }

    /// The world track of `kind`, made empty when there is none: there is one
    /// of each.
    pub fn add_world_track(&mut self, kind: WorldTrack) -> Id {
        self.world_track(kind).unwrap_or_else(|| {
            self.add_track(
                WORLD_BINDING,
                TrackData::Property {
                    component: WORLD.into(),
                    property: kind.property().into(),
                    keys: Vec::new(),
                },
            )
        })
    }

    /// What a world track has its world hold at `t`; `None` with no keys, a
    /// muted track or outside its window.
    pub fn world_value_at(&self, kind: WorldTrack, t: Tick) -> Option<Value> {
        let track = self.tracks.iter().find(|track| {
            track.binding == WORLD_BINDING
                && !track.muted
                && track.active_at(t)
                && matches!(&track.data, TrackData::Property { property, .. }
                    if property == kind.property())
        })?;
        match &track.data {
            TrackData::Property { keys, .. } => evaluate(keys, t),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Picked, SubSequence, Target, TICKS_PER_SECOND};

    fn faded() -> (Sequence, Id) {
        let mut s = Sequence::new("s");
        let track = s.add_world_track(WorldTrack::Fade);
        s.set_key(track, 0, Value::Vector(vec![0.0, 0.0, 0.0, 0.0]));
        s.set_key(
            track,
            TICKS_PER_SECOND,
            Value::Vector(vec![0.0, 0.0, 0.0, 1.0]),
        );
        (s, track)
    }

    #[test]
    fn there_is_one_of_each_and_it_has_no_binding() {
        let (mut s, track) = faded();
        assert_eq!(s.add_world_track(WorldTrack::Fade), track);
        assert!(s.binding(WORLD_BINDING).is_none());
        let half = s
            .world_value_at(WorldTrack::Fade, TICKS_PER_SECOND / 2)
            .unwrap();
        assert!((fade_of(&half).unwrap().weight - 0.5).abs() < 0.01);
        assert_eq!(s.world_value_at(WorldTrack::TimeDilation, 0), None);
    }

    #[test]
    fn values_are_bounded() {
        assert_eq!(
            fade_of(&Value::Vector(vec![2.0, -1.0, 0.5, 9.0])).unwrap(),
            Fade {
                color: [1.0, 0.0, 0.5],
                weight: 1.0
            }
        );
        assert_eq!(dilation_of(&Value::Number(0.0)), Some(DILATION_RANGE.0));
        assert_eq!(fade_of(&Value::Number(1.0)), None);
    }

    #[test]
    fn removing_objects_keeps_them_and_they_copy_and_nest() {
        let (mut s, track) = faded();
        let b = s.add_binding("A", Target::Object("a".into()));
        s.remove_bindings(&[b, WORLD_BINDING].into());
        assert!(s.track(track).is_some());

        let none = Default::default();
        let tracks = [track].into();
        let clip = s
            .copy(Picked {
                keys: &none,
                tracks: &tracks,
                bindings: &none,
                shots: &none,
            })
            .unwrap();
        let mut other = Sequence::new("t");
        let made = other.paste(
            &clip,
            0,
            crate::Onto {
                tracks: &none,
                bindings: &none,
            },
        );
        assert!(made.bindings.is_empty() && other.bindings.is_empty());
        assert!(other.world_track(WorldTrack::Fade).is_some());

        let mut outer = Sequence::new("outer");
        outer.subsequences.push(SubSequence::new(1, "s", 0));
        let (flat, problems) = outer.flatten(&mut |_| Ok(s.clone()));
        assert!(problems.is_empty());
        assert!(flat.world_track(WorldTrack::Fade).is_some());
    }
}
