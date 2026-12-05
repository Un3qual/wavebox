mod portable;
pub use portable::{backup_catalog_with_audio, restore_catalog_with_audio};

use std::path::{Path, PathBuf};

use diesel::{
    QueryableByName, RunQueryDsl, connection::SimpleConnection, sql_query, sql_types::Text,
};

use super::{
    Result, invalid,
    sqlite::{catalog_destination, open_read_only},
};

/// Create a verified SQLite copy of a Wavebox catalog at a new location.
///
/// The copy includes committed WAL state and keeps existing media references.
pub fn copy_catalog(source: &Path, destination: &Path) -> Result<PathBuf> {
    let destination = catalog_destination(destination)?;
    let mut source = open_read_only(source)?;
    check_destination(&destination)?;
    let parent = destination.parent().ok_or("Choose a catalog directory")?;
    let staged = tempfile::NamedTempFile::new_in(parent)?;
    let staged_path = staged
        .path()
        .to_str()
        .ok_or("Choose a UTF-8 catalog path")?;
    source.batch_execute("PRAGMA busy_timeout = 5000;")?;
    sql_query("VACUUM INTO ?")
        .bind::<Text, _>(staged_path)
        .execute(&mut source)?;
    drop(source);

    let mut copied = open_read_only(staged.path())?;
    #[derive(QueryableByName)]
    struct Check {
        #[diesel(sql_type = Text)]
        quick_check: String,
    }
    let check = sql_query("PRAGMA quick_check").get_result::<Check>(&mut copied)?;
    if check.quick_check != "ok" {
        return Err(invalid(format!(
            "Catalog copy failed SQLite verification: {}",
            check.quick_check
        ))
        .into());
    }
    drop(copied);
    staged.as_file().sync_all()?;
    check_destination(&destination)?;
    staged
        .persist_noclobber(&destination)
        .map_err(|failure| failure.error)?;
    Ok(destination)
}

fn check_destination(path: &Path) -> std::io::Result<()> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut related = path.as_os_str().to_os_string();
        related.push(suffix);
        match std::fs::symlink_metadata(&related) {
            Ok(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!(
                        "Choose a different name. {} already exists.",
                        Path::new(&related).display()
                    ),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog_playlists, create_native_playlist};
    use diesel::{RunQueryDsl, connection::SimpleConnection, sql_query};

    #[test]
    fn catalog_backup_includes_live_wal_and_restores_to_a_new_file() -> super::super::Result<()> {
        let temporary = tempfile::tempdir()?;
        let live = temporary.path().join("Live.sqlite");
        let backup = temporary.path().join("Backup.sqlite");
        let restored = temporary.path().join("Restored.sqlite");
        let original_id = create_native_playlist(&live, "Original")?;
        let mut writer = super::super::sqlite::open_for_write(&live)?;
        writer.batch_execute("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;")?;
        let mut reader = super::super::sqlite::open_read_only(&live)?;
        reader.batch_execute("BEGIN")?;
        sql_query("SELECT COUNT(*) AS id FROM playlists")
            .get_result::<super::super::sqlite::Id>(&mut reader)?;
        let later_id = create_native_playlist(&live, "After WAL")?;
        assert!(temporary.path().join("Live.sqlite-wal").is_file());

        let backup_copy = copy_catalog(&live, &backup)?;
        assert_eq!(backup_copy, backup.canonicalize()?);
        let restored_copy = copy_catalog(&backup, &restored)?;
        assert_eq!(restored_copy, restored.canonicalize()?);
        assert_eq!(
            catalog_playlists(&restored)?
                .iter()
                .map(|playlist| playlist.id)
                .collect::<std::collections::BTreeSet<_>>(),
            [original_id, later_id].into()
        );
        let before = std::fs::read(&backup)?;
        assert!(copy_catalog(&restored, &backup).is_err());
        assert_eq!(std::fs::read(&backup)?, before);
        assert!(copy_catalog(&live, &live).is_err());

        let unrelated = temporary.path().join("Unrelated.sqlite");
        let rejected = temporary.path().join("Rejected.sqlite");
        std::fs::File::create(&unrelated)?;
        let mut unrelated_db = super::super::sqlite::open_for_write(&unrelated)?;
        sql_query("CREATE TABLE other (id INTEGER)").execute(&mut unrelated_db)?;
        assert!(copy_catalog(&unrelated, &rejected).is_err());
        assert!(!rejected.exists());
        std::fs::write(
            temporary.path().join("Rejected.sqlite-wal"),
            b"previous file",
        )?;
        assert!(copy_catalog(&live, &rejected).is_err());
        assert!(!rejected.exists());
        Ok(())
    }
}
