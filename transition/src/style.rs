// The looks a change of the games can have.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Style {
    /// arrows pull the map apart, the other one falls into its places
    Build,
    /// a wave of light runs through the world and turns it into lines and then into the other one
    Scan,
    /// floors and walls turn over tile by tile
    Tiles,
    /// rings of the picture turn over like a gyroscope
    Gyro,
    /// the map flies up in cubes, the other one comes down in cubes
    Cubes,
}

impl Style {
    pub const ALL: [Style; 5] = [Style::Scan, Style::Build, Style::Tiles, Style::Gyro, Style::Cubes];

    /// Fewest and best number of frames
    pub fn frames(self) -> (usize, usize) {
        match self {
            Style::Build => (60, 96),
            Style::Scan => (24, 54),
            Style::Tiles => (36, 66),
            Style::Gyro => (24, 56),
            Style::Cubes => (40, 70),
        }
    }
}
