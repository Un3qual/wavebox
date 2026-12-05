use std::{collections::HashSet, path::Path};

use diesel::{
    OptionalExtension, QueryableByName, RunQueryDsl, connection::SimpleConnection, sql_query,
    sql_types::Text,
};

use super::{
    Result,
    metadata::table_exists,
    sqlite::{open_read_only, update_catalog},
};

pub(crate) fn load(path: &Path, volume: &str) -> Result<Option<HashSet<i64>>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let mut connection = open_read_only(path)?;
    if !table_exists(&mut connection, "usb_playlist_selections")? {
        return Ok(None);
    }
    #[derive(QueryableByName)]
    struct Stored {
        #[diesel(sql_type = Text)]
        playlist_ids: String,
    }
    sql_query("SELECT playlist_ids FROM usb_playlist_selections WHERE volume_uuid = ?")
        .bind::<Text, _>(volume)
        .get_result::<Stored>(&mut connection)
        .optional()?
        .map(|stored| Ok(serde_json::from_str(&stored.playlist_ids)?))
        .transpose()
}

pub(crate) fn save(path: &Path, volume: &str, playlists: &HashSet<i64>) -> Result<()> {
    if !path.try_exists()? {
        return Ok(());
    }
    let ids = playlists.iter().collect::<std::collections::BTreeSet<_>>();
    let json = serde_json::to_string(&ids)?;
    update_catalog(path, |connection| {
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS usb_playlist_selections (
                volume_uuid TEXT PRIMARY KEY,
                playlist_ids TEXT NOT NULL CHECK (json_valid(playlist_ids))
            )",
        )?;
        sql_query(
            "INSERT INTO usb_playlist_selections (volume_uuid, playlist_ids) VALUES (?, ?)
                ON CONFLICT(volume_uuid) DO UPDATE SET playlist_ids = excluded.playlist_ids",
        )
        .bind::<Text, _>(volume)
        .bind::<Text, _>(&json)
        .execute(connection)?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_playlist_choices_per_volume_and_preserves_an_explicit_empty_choice() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let catalog = temp.path().join("catalog.sqlite");
        let other = temp.path().join("other.sqlite");
        assert_eq!(load(&catalog, "volume-a")?, None);
        let selected = crate::create_native_playlist(&catalog, "Warmup")?;
        let final_set = crate::create_native_playlist(&catalog, "Final")?;
        crate::create_native_playlist(&other, "Untouched")?;
        assert_eq!(load(&catalog, "volume-a")?, None);
        save(&catalog, "volume-a", &HashSet::from([selected, final_set]))?;
        save(&catalog, "volume-b", &HashSet::new())?;
        assert_eq!(
            load(&catalog, "volume-a")?,
            Some(HashSet::from([selected, final_set]))
        );
        assert_eq!(load(&catalog, "volume-b")?, Some(HashSet::new()));
        assert_eq!(load(&other, "volume-a")?, None);
        Ok(())
    }
}
