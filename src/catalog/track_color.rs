use baken_export::pdb::fixed::COLORS;
use diesel::{
    OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Integer, Nullable},
};

use super::{Result, metadata::table_exists};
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

fn ensure_track_colors(connection: &mut SqliteConnection) -> Result<()> {
    connection.batch_execute(
        "CREATE TABLE IF NOT EXISTS track_colors (
            track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
            source_id INTEGER CHECK (source_id BETWEEN 1 AND 8),
            edited_id INTEGER CHECK (edited_id BETWEEN 0 AND 8)
        )",
    )?;
    Ok(())
}

pub(super) fn refresh_track_color(
    connection: &mut SqliteConnection,
    id: i64,
    color: Option<TrackColor>,
) -> Result<()> {
    if let Some(color) = color {
        ensure_track_colors(connection)?;
        sql_query(
            "INSERT INTO track_colors (track_id, source_id) VALUES (?, ?)
                   ON CONFLICT (track_id) DO UPDATE SET source_id = excluded.source_id",
        )
        .bind::<BigInt, _>(id)
        .bind::<Integer, _>(i32::from(color.device_id()))
        .execute(connection)?;
    } else if table_exists(connection, "track_colors")? {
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
    ensure_track_colors(connection)?;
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
    if !table_exists(connection, "track_colors")? {
        return Ok(None);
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

pub(super) fn track_color_projection(
    connection: &mut SqliteConnection,
    aliases: bool,
) -> Result<(&'static str, &'static str)> {
    if !table_exists(connection, "track_colors")? {
        return Ok(("NULL AS color_id", ""));
    }
    let field = if aliases {
        "nullif(coalesce(tc.edited_id, tc.source_id, (
            SELECT ac.source_id FROM duplicate_track_aliases a JOIN track_colors ac ON ac.track_id = a.alias_id
            WHERE a.canonical_id = t.id AND ac.source_id IS NOT NULL ORDER BY a.alias_id LIMIT 1)), 0) AS color_id"
    } else {
        "nullif(coalesce(tc.edited_id, tc.source_id), 0) AS color_id"
    };
    Ok((field, " LEFT JOIN track_colors tc ON tc.track_id = t.id"))
}
