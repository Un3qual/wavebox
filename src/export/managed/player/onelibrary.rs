use std::{
    error::Error,
    fs::{self, File},
    io,
    path::Path,
};

use diesel::{
    Connection, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::DefaultLoadingMode,
    sql_query,
    sql_types::{BigInt, Text},
};
use rbox::db::{ConnectionOptions, OpenMode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub(in crate::export::managed) const DATABASE: &str = "rekordbox/exportLibrary.db";
const PLAYER_TABLES: [&str; 3] = ["cue", "history", "history_content"];

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::export::managed) struct Baseline {
    schema: [u8; 32],
    protected: [u8; 32],
}

impl Baseline {
    pub(in crate::export::managed) fn record(
        root: &Path,
        expected: &[u8; 32],
        keep_player_edits: bool,
    ) -> Result<Self> {
        with_verified_copy(root, expected, |copy| {
            let mut connection = open(copy)?;
            if keep_player_edits {
                validate_player_rows(&mut connection)?;
            } else if has_player_rows(&mut connection)? {
                return Err(
                    "Generated OneLibrary unexpectedly contains database cues or histories".into(),
                );
            }
            Ok(Self {
                schema: schema_digest(&mut connection)?,
                protected: protected_digest(&mut connection, &[])?,
            })
        })
    }

    pub(in crate::export::managed) fn check(
        &self,
        root: &Path,
        expected: &[u8; 32],
        removed: &[i64],
    ) -> Result<bool> {
        with_verified_copy(root, expected, |copy| {
            let mut connection = open(copy)?;
            if schema_digest(&mut connection)? != self.schema {
                return Err("OneLibrary schema changed".into());
            }
            if protected_digest(&mut connection, removed)? != self.protected {
                return Err("OneLibrary tracks, playlists, or other protected data changed".into());
            }
            validate_player_rows(&mut connection)?;
            has_player_rows(&mut connection)
        })
    }
}

pub(in crate::export::managed) fn remove_playlists(path: &Path, removed: &[i64]) -> Result<()> {
    let options = ConnectionOptions {
        open_mode: OpenMode::ReadWrite,
        ..ConnectionOptions::default()
    };
    let mut connection = rbox::onelib::establish_connection(path, &options)?;
    let ids = serde_json::to_string(removed)?;
    connection.transaction(|connection| {
        sql_query("DELETE FROM playlist_content WHERE playlist_id IN (SELECT value FROM json_each(?))")
            .bind::<Text, _>(&ids).execute(connection)?;
        let deleted = sql_query("DELETE FROM playlist WHERE playlist_id IN (SELECT value FROM json_each(?)) AND attribute = 0")
            .bind::<Text, _>(&ids).execute(connection)?;
        if deleted != removed.len() {
            return Err("OneLibrary playlists changed after the review".into());
        }
        Ok(())
    })
}

// SQLCipher only opens a private copy tied to the exact bytes in the managed inventory.
pub(in crate::export::managed) fn with_verified_copy<T>(
    root: &Path,
    expected: &[u8; 32],
    operation: impl FnOnce(&Path) -> Result<T>,
) -> Result<T> {
    let scratch = tempfile::tempdir()?;
    let path = scratch.path().join("exportLibrary.db");
    fs::copy(root.join(DATABASE), &path)?;
    let mut hash = Sha256::new();
    io::copy(&mut File::open(&path)?, &mut hash)?;
    if <[u8; 32]>::from(hash.finalize()) != *expected {
        return Err("OneLibrary changed while copying".into());
    }
    operation(&path)
}

fn open(path: &Path) -> Result<SqliteConnection> {
    let options = ConnectionOptions {
        open_mode: OpenMode::ReadOnly,
        ..ConnectionOptions::default()
    };
    Ok(rbox::onelib::establish_connection(path, &options)?)
}

#[derive(QueryableByName)]
struct Row {
    #[diesel(sql_type = Text)]
    value: String,
}

#[derive(QueryableByName)]
struct Count {
    #[diesel(sql_type = BigInt)]
    value: i64,
}

fn field(hash: &mut Sha256, value: &str) {
    hash.update((value.len() as u64).to_le_bytes());
    hash.update(value.as_bytes());
}

fn hash_rows(connection: &mut SqliteConnection, hash: &mut Sha256, query: &str) -> Result<()> {
    for row in sql_query(query).load_iter::<Row, DefaultLoadingMode>(connection)? {
        hash.update([1]);
        field(hash, &row?.value);
    }
    Ok(())
}

fn schema_digest(connection: &mut SqliteConnection) -> Result<[u8; 32]> {
    let mut hash = Sha256::new();
    hash_rows(
        connection,
        &mut hash,
        "SELECT json_array(type, name, tbl_name, sql) AS value FROM sqlite_schema ORDER BY value COLLATE BINARY",
    )?;
    hash_rows(
        connection,
        &mut hash,
        "SELECT json_array((SELECT user_version FROM pragma_user_version),
                           (SELECT application_id FROM pragma_application_id)) AS value",
    )?;
    Ok(hash.finalize().into())
}

fn columns(connection: &mut SqliteConnection, table: &str) -> Result<Vec<String>> {
    let names = sql_query("SELECT name AS value FROM pragma_table_xinfo(?) ORDER BY cid")
        .bind::<Text, _>(table)
        .load::<Row>(connection)?;
    Ok(names.into_iter().map(|row| row.value).collect())
}

fn identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn protected_digest(connection: &mut SqliteConnection, removed: &[i64]) -> Result<[u8; 32]> {
    let tables = sql_query(
        "SELECT name AS value FROM sqlite_schema WHERE type = 'table' ORDER BY name COLLATE BINARY",
    )
    .load::<Row>(connection)?;
    let mut hash = Sha256::new();
    let ids = removed
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    for table in tables.into_iter().map(|row| row.value) {
        if PLAYER_TABLES.contains(&table.as_str()) {
            continue;
        }
        hash.update([0]);
        field(&mut hash, &table);
        // Preserve storage type and every text/blob byte. SQLite's default REAL-to-text
        // conversion is lossy, so request enough significant digits to round-trip a double.
        let encoded = columns(connection, &table)?.into_iter().map(|name| {
            let column = identifier(&name);
            format!("typeof({column}) || ':' || CASE typeof({column}) WHEN 'real' THEN printf('%!.26g', {column}) ELSE hex(CAST({column} AS BLOB)) END")
        }).collect::<Vec<_>>().join(", ");
        let selection =
            if !removed.is_empty() && matches!(table.as_str(), "playlist" | "playlist_content") {
                format!(" WHERE playlist_id NOT IN ({ids})")
            } else {
                String::new()
            };
        let table = identifier(&table);
        hash_rows(
            connection,
            &mut hash,
            &format!(
                "SELECT json_array(rowid, {encoded}) AS value FROM {table}{selection} ORDER BY value COLLATE BINARY"
            ),
        )?;
    }
    Ok(hash.finalize().into())
}

fn number(connection: &mut SqliteConnection, sql: &str) -> Result<i64> {
    Ok(sql_query(sql).get_result::<Count>(connection)?.value)
}

fn has_player_rows(connection: &mut SqliteConnection) -> Result<bool> {
    Ok(number(
        connection,
        "SELECT EXISTS(SELECT 1 FROM cue) OR EXISTS(SELECT 1 FROM history) OR EXISTS(SELECT 1 FROM history_content) AS value",
    )? != 0)
}

fn validate_player_rows(connection: &mut SqliteConnection) -> Result<()> {
    if number(
        connection,
        "SELECT count(*) AS value FROM pragma_integrity_check WHERE integrity_check != 'ok'",
    )? != 0
        || number(
            connection,
            "SELECT count(*) AS value FROM pragma_foreign_key_check",
        )? != 0
    {
        return Err("OneLibrary database integrity check failed".into());
    }

    // Cue fields beyond timing and kind are not restored by this readback path.
    let unsupported = columns(connection, "cue")?
        .into_iter()
        .filter(|name| {
            ![
                "cue_id",
                "content_id",
                "kind",
                "inUsec",
                "outUsec",
                "cueComment",
            ]
            .contains(&name.as_str())
        })
        .map(|name| format!(" OR coalesce(c.{}, 0) != 0", identifier(&name)))
        .collect::<Vec<_>>()
        .join("");
    if number(connection, &format!(
        "SELECT EXISTS(SELECT 1 FROM cue c LEFT JOIN content t ON t.content_id = c.content_id
          WHERE t.content_id IS NULL OR c.cue_id <= 0 OR typeof(c.kind) != 'integer'
          OR c.kind NOT BETWEEN 0 AND 8 OR typeof(c.inUsec) != 'integer' OR c.inUsec < 0
          OR (c.outUsec IS NOT NULL AND (typeof(c.outUsec) != 'integer'
              OR (c.outUsec != 0 AND c.outUsec <= c.inUsec)))
          OR max(c.inUsec, coalesce(c.outUsec, 0)) > (t.length + 1) * 1000000
          OR coalesce(c.cueComment, '') != '' {unsupported})
          OR EXISTS(SELECT 1 FROM cue WHERE kind > 0 GROUP BY content_id, kind HAVING count(*) > 1) AS value"
    ))? != 0 {
        return Err("OneLibrary has unsupported or invalid cue edits".into());
    }
    if number(connection,
        "SELECT EXISTS(SELECT 1 FROM history
           WHERE history_id <= 0 OR attribute != 0 OR history_id_parent != 0
           OR typeof(sequenceNo) != 'integer' OR sequenceNo < 0 OR typeof(name) != 'text')
         OR EXISTS(SELECT 1 FROM history_content e LEFT JOIN content c ON c.content_id = e.content_id
           LEFT JOIN history h ON h.history_id = e.history_id
           WHERE c.content_id IS NULL OR h.history_id IS NULL
           OR typeof(e.sequenceNo) != 'integer' OR e.sequenceNo < 0)
         OR EXISTS(SELECT 1 FROM history_content GROUP BY history_id, sequenceNo HAVING count(*) > 1) AS value")? != 0 {
        return Err("OneLibrary has unsupported or invalid history edits".into());
    }
    Ok(())
}
