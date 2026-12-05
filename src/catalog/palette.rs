use std::path::Path;

use diesel::{
    QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Integer},
};

use super::{
    Result, invalid,
    metadata::table_exists,
    sqlite::{open_read_only, update_catalog},
};

pub(crate) const PALETTE_SIZE: usize = 4;
pub(crate) type PlaylistPalettes = [[Option<i64>; PALETTE_SIZE]; PALETTE_SIZE];

pub(crate) fn playlist_palettes(path: &Path) -> Result<PlaylistPalettes> {
    if !path.try_exists()? {
        return Ok(PlaylistPalettes::default());
    }
    palettes_in(&mut open_read_only(path)?)
}

fn palettes_in(connection: &mut SqliteConnection) -> Result<PlaylistPalettes> {
    let mut palettes = PlaylistPalettes::default();
    if table_exists(connection, "playlist_palette_slots")? {
        #[derive(QueryableByName)]
        struct Slot {
            #[diesel(sql_type = Integer)]
            palette: i32,
            #[diesel(sql_type = Integer)]
            slot: i32,
            #[diesel(sql_type = BigInt)]
            playlist_id: i64,
        }
        let slots = sql_query("SELECT palette, slot, playlist_id FROM playlist_palette_slots")
            .load::<Slot>(connection)?;
        for slot in slots {
            let target = palettes
                .get_mut(usize::try_from(slot.palette)?)
                .and_then(|palette| palette.get_mut(usize::try_from(slot.slot).ok()?))
                .ok_or_else(|| invalid("Invalid playlist palette slot"))?;
            *target = Some(slot.playlist_id);
        }
    }
    Ok(palettes)
}

pub(crate) fn set_playlist_palette_slot(
    path: &Path,
    palette: usize,
    slot: usize,
    playlist: Option<i64>,
) -> Result<PlaylistPalettes> {
    if palette >= PALETTE_SIZE || slot >= PALETTE_SIZE {
        return Err(invalid("Choose a valid playlist palette slot").into());
    }
    let palette = i32::try_from(palette)?;
    let slot = i32::try_from(slot)?;
    update_catalog(path, |connection| {
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS playlist_palette_slots (
                palette INTEGER NOT NULL CHECK(palette BETWEEN 0 AND 3),
                slot INTEGER NOT NULL CHECK(slot BETWEEN 0 AND 3),
                playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
                PRIMARY KEY(palette, slot)
             )",
        )?;
        if let Some(playlist) = playlist {
            sql_query(
                "INSERT INTO playlist_palette_slots (palette, slot, playlist_id) VALUES (?, ?, ?)
                       ON CONFLICT(palette, slot) DO UPDATE SET playlist_id = excluded.playlist_id",
            )
            .bind::<Integer, _>(palette)
            .bind::<Integer, _>(slot)
            .bind::<BigInt, _>(playlist)
            .execute(connection)?;
        } else {
            sql_query("DELETE FROM playlist_palette_slots WHERE palette = ? AND slot = ?")
                .bind::<Integer, _>(palette)
                .bind::<Integer, _>(slot)
                .execute(connection)?;
        }
        palettes_in(connection)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_slots_follow_playlists_and_replace_only_the_chosen_slot() -> super::super::Result<()>
    {
        let temporary = tempfile::tempdir()?;
        let catalog = temporary.path().join("Catalog.sqlite");
        let first = crate::create_native_playlist(&catalog, "First")?;
        let second = crate::create_native_playlist(&catalog, "Second")?;
        assert_eq!(playlist_palettes(&catalog)?, [[None; 4]; 4]);
        set_playlist_palette_slot(&catalog, 0, 1, Some(first))?;
        set_playlist_palette_slot(&catalog, 3, 0, Some(first))?;
        set_playlist_palette_slot(&catalog, 0, 1, Some(second))?;
        let saved = playlist_palettes(&catalog)?;
        assert_eq!(saved[0][1], Some(second));
        assert_eq!(saved[3][0], Some(first));
        assert!(set_playlist_palette_slot(&catalog, 0, 1, Some(i64::MAX)).is_err());
        assert_eq!(playlist_palettes(&catalog)?, saved);
        set_playlist_palette_slot(&catalog, 0, 1, None)?;
        assert_eq!(playlist_palettes(&catalog)?[0][1], None);
        assert_eq!(playlist_palettes(&catalog)?[3][0], Some(first));
        Ok(())
    }
}
