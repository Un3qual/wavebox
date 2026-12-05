use crate::catalog::crossfader::{CrossfaderAssignment, CrossfaderCurve};

const CUT_RAMP: f32 = 0.05;

impl CrossfaderAssignment {
    pub fn label(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::Thru => "THRU",
            Self::B => "B",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::A => Self::Thru,
            Self::Thru => Self::B,
            Self::B => Self::A,
        }
    }
}

impl CrossfaderCurve {
    pub fn label(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::EqualPower => "Equal Power",
            Self::Cut => "Cut",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Linear => Self::EqualPower,
            Self::EqualPower => Self::Cut,
            Self::Cut => Self::Linear,
        }
    }

    pub fn gain(self, assignment: CrossfaderAssignment, position: f32) -> f32 {
        let opening = match assignment {
            CrossfaderAssignment::A => 1.0 - position,
            CrossfaderAssignment::Thru => return 1.0,
            CrossfaderAssignment::B => position,
        };
        match self {
            Self::Linear => opening,
            Self::EqualPower => (opening * std::f32::consts::FRAC_PI_2).sin(),
            Self::Cut => (opening / CUT_RAMP).min(1.0),
        }
    }
}
