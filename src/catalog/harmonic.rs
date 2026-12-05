use std::path::Path;

use diesel::{
    OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Integer, Text},
};

use crate::MusicalKey;

use super::{
    Result,
    duplicates::ensure_active_track,
    invalid,
    preparation::{ensure_analysis_unlocked, track_analysis_locked},
    sqlite::update_catalog,
};

/// Store a detected key only while the track still points to the analyzed file.
pub fn save_detected_key(
    catalog: &Path,
    id: i64,
    media: &Path,
    key: MusicalKey,
) -> Result<MusicalKey> {
    let media = media
        .to_str()
        .ok_or_else(|| invalid("Audio path is not UTF-8"))?;
    update_catalog(catalog, |connection| {
        ensure_active_track(connection, id)?;
        ensure_analysis_unlocked(track_analysis_locked(connection, id)?)?;
        #[derive(QueryableByName)]
        struct Key {
            #[diesel(sql_type = Integer)]
            code: i32,
        }
        ensure_key_table(connection)?;
        sql_query(
            "INSERT OR IGNORE INTO track_keys (track_id, code)
            SELECT id, ? FROM tracks WHERE id = ? AND local_path = ?",
        )
        .bind::<Integer, _>(key.code())
        .bind::<BigInt, _>(id)
        .bind::<Text, _>(media)
        .execute(connection)?;
        let stored = sql_query(
            "SELECT k.code FROM track_keys k JOIN tracks t ON t.id = k.track_id
            WHERE t.id = ? AND t.local_path = ?",
        )
        .bind::<BigInt, _>(id)
        .bind::<Text, _>(media)
        .get_result::<Key>(connection)
        .optional()?;
        stored
            .and_then(|stored| MusicalKey::from_code(stored.code))
            .ok_or_else(|| invalid("Track audio changed during key analysis").into())
    })
}

#[cfg(test)]
#[test]
fn key_persists_without_replacing_an_earlier_result() -> Result<()> {
    use crate::{add_local_audio, catalog_playlist_tracks, create_native_playlist};

    let dir = tempfile::tempdir()?;
    let catalog = dir.path().join("catalog.sqlite");
    let audio = dir.path().join("chord.wav");
    let mut writer = hound::WavWriter::create(
        &audio,
        hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    writer.write_sample(1_i16)?;
    writer.finalize()?;
    let playlist = create_native_playlist(&catalog, "Keys")?;
    add_local_audio(&catalog, playlist, std::slice::from_ref(&audio))?;
    let track = &catalog_playlist_tracks(&catalog, playlist)?[0];
    let id = track.id;
    let audio = Path::new(track.local_path.as_deref().ok_or("missing audio path")?);
    let original = MusicalKey::from_code(0).unwrap();
    let result = save_detected_key(&catalog, id, audio, original)?;
    assert_eq!(result, original);
    assert_eq!(
        save_detected_key(&catalog, id, audio, MusicalKey::from_code(5).unwrap())?,
        original
    );
    assert_eq!(
        catalog_playlist_tracks(&catalog, playlist)?[0].key_code,
        Some(original.code())
    );
    assert!(save_detected_key(&catalog, id, &dir.path().join("different.wav"), original).is_err());
    Ok(())
}

fn ensure_key_table(connection: &mut SqliteConnection) -> Result<()> {
    connection.batch_execute(
        "CREATE TABLE IF NOT EXISTS track_keys (
             track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
             code INTEGER NOT NULL CHECK (code BETWEEN 0 AND 23))",
    )?;
    Ok(())
}

pub(super) fn import_key_in(
    connection: &mut SqliteConnection,
    id: i64,
    key: MusicalKey,
) -> Result<()> {
    ensure_key_table(connection)?;
    sql_query("INSERT OR IGNORE INTO track_keys (track_id, code) VALUES (?, ?)")
        .bind::<BigInt, _>(id)
        .bind::<Integer, _>(key.code())
        .execute(connection)?;
    Ok(())
}
