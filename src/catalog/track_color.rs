use baken_export::pdb::fixed::COLORS;
use diesel::{
    OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection, sql_query,
    sql_types::{BigInt, Integer, Nullable},
};

use super::Result;
use serde::{Deserialize, Serialize};

/// A color in the track palette shared by Device Library and OneLibrary.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum TrackColor {
    Pink = 1,
    Red,
    Orange,
    Yellow,
    Green,
    Aqua,
    Blue,
    Purple,
}

impl TrackColor {
    pub const PALETTE: [Self; 8] = [
        Self::Pink,
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Aqua,
        Self::Blue,
        Self::Purple,
    ];

    pub fn from_device_id(id: u8) -> Option<Self> {
        Self::PALETTE.get(usize::from(id.checked_sub(1)?)).copied()
    }

    pub fn device_id(self) -> u8 {
        self as u8
    }

    pub fn name(self) -> &'static str {
        COLORS[usize::from(self.device_id()) - 1].1
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::PALETTE
            .into_iter()
            .find(|color| color.name().eq_ignore_ascii_case(name.trim()))
    }

    pub(super) fn from_xml(value: &str) -> Option<Self> {
        let value = value.trim();
        let value = value
            .strip_prefix("0x")
            .or_else(|| value.strip_prefix("0X"))
            .unwrap_or(value);
        let rgb = u32::from_str_radix(value, 16).ok()?;
        Self::from_device_rgb(rgb)
    }

    pub(crate) fn from_device_rgb(rgb: u32) -> Option<Self> {
        let &(id, _, _) = COLORS.iter().find(|&&(_, _, color)| color == rgb)?;
        Self::from_device_id(id)
    }

    pub(crate) fn device_rgb(self) -> u32 {
        COLORS[usize::from(self.device_id()) - 1].2
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn display_rgb(self) -> u32 {
        let color = super::CueColor::PALETTE[usize::from(self.device_id()) - 1];
        let (r, g, b) = color.rgb();
        u32::from_be_bytes([0, r, g, b])
    }
}

pub(super) fn refresh_track_color(
    connection: &mut SqliteConnection,
    id: i64,
    color: Option<TrackColor>,
) -> Result<()> {
    if let Some(color) = color {
        sql_query(
            "INSERT INTO track_colors (track_id, source_id) VALUES (?, ?)
                   ON CONFLICT (track_id) DO UPDATE SET source_id = excluded.source_id",
        )
        .bind::<BigInt, _>(id)
        .bind::<Integer, _>(i32::from(color.device_id()))
        .execute(connection)?;
    } else {
        sql_query("UPDATE track_colors SET source_id = NULL WHERE track_id = ?")
            .bind::<BigInt, _>(id)
            .execute(connection)?;
    }
    Ok(())
}

pub(super) fn save_track_color(
    connection: &mut SqliteConnection,
    id: i64,
    color: Option<TrackColor>,
) -> Result<()> {
    sql_query(
        "INSERT INTO track_colors (track_id, edited_id) VALUES (?, ?)
               ON CONFLICT (track_id) DO UPDATE SET edited_id = excluded.edited_id",
    )
    .bind::<BigInt, _>(id)
    .bind::<Integer, _>(color.map_or(0, |color| i32::from(color.device_id())))
    .execute(connection)?;
    Ok(())
}

pub(super) fn load_track_color_edit(
    connection: &mut SqliteConnection,
    id: i64,
) -> Result<Option<Option<TrackColor>>> {
    #[derive(QueryableByName)]
    struct Row {
        #[diesel(sql_type = Nullable<Integer>)]
        edited_id: Option<i32>,
    }
    Ok(
        sql_query("SELECT edited_id FROM track_colors WHERE track_id = ?")
            .bind::<BigInt, _>(id)
            .get_result::<Row>(connection)
            .optional()?
            .and_then(|color| color.edited_id)
            .map(|id| u8::try_from(id).ok().and_then(TrackColor::from_device_id)),
    )
}
