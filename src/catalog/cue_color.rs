use serde::{Deserialize, Serialize};

/// A cue palette color or an RGB color imported from a device hot cue.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CueColor {
    Pink,
    Red,
    Orange,
    Yellow,
    Green,
    Aqua,
    Blue,
    Purple,
    Custom([u8; 3]),
}

impl CueColor {
    // Memory-cue indices follow the ANLZ palette, starting at one.
    pub(crate) const PALETTE: [Self; 8] = [
        Self::Pink,
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Aqua,
        Self::Blue,
        Self::Purple,
    ];

    pub fn rgb(self) -> (u8, u8, u8) {
        match self {
            Self::Pink => (246, 108, 172),
            Self::Red => (248, 78, 87),
            Self::Orange => (247, 145, 67),
            Self::Yellow => (242, 208, 94),
            Self::Green => (84, 200, 107),
            Self::Aqua => (44, 211, 186),
            Self::Blue => (92, 155, 249),
            Self::Purple => (174, 123, 242),
            Self::Custom([r, g, b]) => (r, g, b),
        }
    }

    pub(crate) fn from_hot_rgb(rgb: (u8, u8, u8)) -> Option<Self> {
        match rgb {
            // ANLZ represents the unassigned color and the usual default green differently.
            (0, 0, 0) | (26, 255, 0) => None,
            (r, g, b) => Some(
                Self::PALETTE
                    .into_iter()
                    .find(|color| color.rgb() == rgb)
                    .unwrap_or(Self::Custom([r, g, b])),
            ),
        }
    }

    pub(crate) fn from_memory_index(index: u8) -> Option<Self> {
        Self::PALETTE
            .get(usize::from(index.checked_sub(1)?))
            .copied()
    }

    pub(crate) fn memory_index(self) -> u8 {
        Self::PALETTE
            .iter()
            .position(|&color| color == self)
            .map_or(0, |index| index as u8 + 1)
    }
}
