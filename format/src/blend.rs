//! How the view moves between gameplay and a sequence's cameras.

use serde::{Deserialize, Serialize};

/// The shape of a camera blend.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlendCurve {
    Linear,
    EaseIn,
    EaseOut,
    #[default]
    EaseInOut,
}

impl BlendCurve {
    pub const ALL: [BlendCurve; 4] = [Self::Linear, Self::EaseIn, Self::EaseOut, Self::EaseInOut];

    pub fn label(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::EaseIn => "Ease in",
            Self::EaseOut => "Ease out",
            Self::EaseInOut => "Ease in out",
        }
    }

    /// The weight at `x` of the way, both 0 to 1.
    pub fn at(self, x: f64) -> f64 {
        let x = x.clamp(0.0, 1.0);
        match self {
            Self::Linear => x,
            Self::EaseIn => x * x,
            Self::EaseOut => 1.0 - (1.0 - x) * (1.0 - x),
            Self::EaseInOut => x * x * (3.0 - 2.0 * x),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_curve_runs_from_nothing_to_all() {
        for curve in BlendCurve::ALL {
            assert_eq!(curve.at(0.0), 0.0);
            assert_eq!(curve.at(1.0), 1.0);
            assert_eq!(curve.at(2.0), 1.0);
            let mut last = 0.0;
            for i in 1..=10 {
                let w = curve.at(f64::from(i) / 10.0);
                assert!(w >= last);
                last = w;
            }
        }
    }
}
