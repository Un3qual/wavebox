use std::error::Error;
use std::path::Path;

use diesel::connection::SimpleConnection;
use diesel::{
    Connection, RunQueryDsl, SqliteConnection, sql_query,
    sql_types::{BigInt, Text},
};
use rbox::OneLibrary;
use rbox::db::ConnectionOptions;

pub(super) fn create_for_export(
    path: &Path,
    library_id: i64,
) -> Result<OneLibrary, Box<dyn Error>> {
    let options = ConnectionOptions::for_export();
    drop(OneLibrary::create_with_open_options(
        path, library_id, &options,
    )?);
    let mut connection = rbox::onelib::establish_connection(path, &options)?;
    connection.transaction(|connection| -> Result<(), Box<dyn Error>> {
        let populated = sql_query(
            "SELECT (SELECT COUNT(*) FROM album) + (SELECT COUNT(*) FROM content) AS count",
        )
        .get_result::<Count>(connection)?;
        if populated.count != 0 {
            return Err("expected empty album and content tables in the new OneLibrary".into());
        }

        // rbox 0.3.2 initializes these tables with nonexistent parent key
        // columns and a spelling that differs from its own content model.
        let album = table_definition(connection, "album")?.replace("(`id`)", "");
        let content = table_definition(connection, "content")?
            .replace("(`id`)", "")
            .replace("`originalartist_id`", "`artist_id_originalArtist`");
        connection.batch_execute("DROP TABLE content; DROP TABLE album;")?;
        connection.batch_execute(&album)?;
        connection.batch_execute(&content)?;
        // The native export exposes play count as a browse/sort field.
        connection.batch_execute("ALTER TABLE content ADD COLUMN djPlayCount INTEGER DEFAULT 0")?;
        if foreign_key_violations(connection)? != 0 {
            return Err("the new OneLibrary has invalid references".into());
        }
        Ok(())
    })?;
    drop(connection);
    Ok(OneLibrary::from_path_with_open_options(path, &options)?)
}

#[derive(diesel::QueryableByName)]
struct TableDefinition {
    #[diesel(sql_type = Text)]
    sql: String,
}

#[derive(diesel::QueryableByName)]
struct Count {
    #[diesel(sql_type = BigInt)]
    count: i64,
}

fn table_definition(connection: &mut SqliteConnection, table: &str) -> diesel::QueryResult<String> {
    sql_query("SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = ?")
        .bind::<Text, _>(table)
        .get_result::<TableDefinition>(connection)
        .map(|definition| definition.sql)
}

fn foreign_key_violations(connection: &mut SqliteConnection) -> diesel::QueryResult<i64> {
    sql_query("SELECT COUNT(*) AS count FROM pragma_foreign_key_check")
        .get_result::<Count>(connection)
        .map(|result| result.count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_database_passes_foreign_key_check() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("exportLibrary.db");
        drop(create_for_export(&path, 1)?);
        let mut connection =
            rbox::onelib::establish_connection(&path, &ConnectionOptions::for_export())?;
        let enforcement = sql_query("SELECT foreign_keys AS count FROM pragma_foreign_keys")
            .get_result::<Count>(&mut connection)?;
        assert_eq!(enforcement.count, 1);
        assert_eq!(foreign_key_violations(&mut connection)?, 0);
        Ok(())
    }

    #[test]
    fn new_tracks_have_a_device_play_count() -> Result<(), Box<dyn Error>> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("exportLibrary.db");
        let library = create_for_export(&path, 1)?;
        let mut track = rbox::onelib::models::NewContent::new("/Contents/Intro.wav");
        track.file_type = Some(rbox::core::enums::FileType::WAV.into());
        library.insert_content(track)?;
        drop(library);

        let mut connection =
            rbox::onelib::establish_connection(&path, &ConnectionOptions::for_export())?;
        let count = sql_query("SELECT djPlayCount AS count FROM content")
            .get_result::<Count>(&mut connection)?;
        assert_eq!(count.count, 0);
        Ok(())
    }
}
