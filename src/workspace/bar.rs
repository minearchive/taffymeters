//! What an AppBar asks of the desktop: one screen edge and how much of it to reserve.
//!
//! The reservation itself is Win32 work (`super::appbar`), but the setting is part of a
//! window's saved state, so it is kept free of platform types.

use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

/// Narrowest and widest strip a bar may reserve, in logical points.
pub(crate) const THICKNESS_RANGE: RangeInclusive<i32> = 8..=512;
pub(crate) const DEFAULT_THICKNESS: i32 = 48;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BarEdge {
    #[default]
    Top,
    Bottom,
    Left,
    Right,
}

impl BarEdge {
    pub(crate) const ALL: [Self; 4] = [Self::Top, Self::Bottom, Self::Left, Self::Right];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Top => "Top",
            Self::Bottom => "Bottom",
            Self::Left => "Left",
            Self::Right => "Right",
        }
    }
}

/// A strip of the window's monitor that the shell keeps free of other applications'
/// windows; the window itself is moved onto it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Bar {
    pub(crate) edge: BarEdge,
    /// Logical points across the anchored edge, within `THICKNESS_RANGE`; the platform
    /// scales it to physical pixels at the window's DPI.
    pub(crate) thickness: i32,
}

impl Default for Bar {
    fn default() -> Self {
        Self {
            edge: BarEdge::Top,
            thickness: DEFAULT_THICKNESS,
        }
    }
}

impl Bar {
    /// Clamps a bar read from a file or a session to what the desktop can honor.
    pub(crate) fn clamped(self) -> Self {
        Self {
            edge: self.edge,
            thickness: self
                .thickness
                .clamp(*THICKNESS_RANGE.start(), *THICKNESS_RANGE.end()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_thickness_is_clamped_to_what_the_desktop_accepts() {
        let thick = |thickness| {
            Bar {
                edge: BarEdge::Bottom,
                thickness,
            }
            .clamped()
            .thickness
        };
        assert_eq!(thick(48), 48);
        assert_eq!(thick(0), *THICKNESS_RANGE.start());
        assert_eq!(thick(-20), *THICKNESS_RANGE.start());
        assert_eq!(thick(5000), *THICKNESS_RANGE.end());
    }

    #[test]
    fn the_default_bar_sits_on_the_top_edge() {
        let bar = Bar::default();
        assert_eq!(bar.edge, BarEdge::Top);
        assert_eq!(bar.thickness, DEFAULT_THICKNESS);
    }
}
