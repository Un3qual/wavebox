use std::collections::BTreeSet;

use diesel::{
    RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    deserialize::{self, FromSql},
    sql_query,
    sql_types::{BigInt, Text},
    sqlite::SqliteValue,
};

use super::{Result, invalid, metadata::table_exists, sqlite::Id};

/// Add or remove a named My Tag across the selected tracks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MyTagEdit {
    Assign(String),
    Remove(String),
}

impl MyTagEdit {
    fn name(&self) -> &str {
        match self {
            Self::Assign(name) | Self::Remove(name) => name.trim(),
        }
    }

    pub(super) fn validate(&self) -> Result<()> {
        let name = self.name();
        if name.is_empty()
            || name.chars().any(char::is_control)
            || name.encode_utf16().count() > 512
        {
            return Err(invalid("Enter a valid My Tag name").into());
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct MyTagNames(pub(super) Vec<String>);

impl FromSql<Text, diesel::sqlite::Sqlite> for MyTagNames {
    fn from_sql(value: SqliteValue<'_, '_, '_>) -> deserialize::Result<Self> {
        let json = <String as FromSql<Text, diesel::sqlite::Sqlite>>::from_sql(value)?;
        Ok(Self(serde_json::from_str(&json)?))
    }
}

pub(super) fn my_tag_projection(connection: &mut SqliteConnection) -> Result<&'static str> {
    Ok(if table_exists(connection, "track_my_tags")? {
        "(SELECT json_group_array(name) FROM (
            SELECT mt.name FROM track_my_tags tt JOIN my_tags mt ON mt.id = tt.tag_id
            WHERE tt.track_id = t.id ORDER BY mt.folded
        )) AS my_tags"
    } else {
        "'[]' AS my_tags"
    })
}

pub(super) fn edit_my_tag_in(
    connection: &mut SqliteConnection,
    ids: &BTreeSet<i64>,
    edit: &MyTagEdit,
) -> Result<()> {
    let name = edit.name();
    let folded = name.to_lowercase();
    let ids = serde_json::to_string(ids)?;
    match edit {
        MyTagEdit::Assign(_) => {
            connection.batch_execute(
                "CREATE TABLE IF NOT EXISTS my_tags (
                    id INTEGER PRIMARY KEY, name TEXT NOT NULL, folded TEXT NOT NULL UNIQUE
                );
                CREATE TABLE IF NOT EXISTS track_my_tags (
                    track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                    tag_id INTEGER NOT NULL REFERENCES my_tags(id) ON DELETE CASCADE,
                    PRIMARY KEY (track_id, tag_id)
                );",
            )?;
            let id = sql_query("INSERT INTO my_tags (name, folded) VALUES (?, ?)
                                ON CONFLICT (folded) DO UPDATE SET folded = excluded.folded RETURNING id")
                .bind::<Text, _>(name)
                .bind::<Text, _>(&folded)
                .get_result::<Id>(connection)?
                .id;
            sql_query("INSERT OR IGNORE INTO track_my_tags (track_id, tag_id) SELECT value, ? FROM json_each(?)")
                .bind::<BigInt, _>(id)
                .bind::<Text, _>(ids)
                .execute(connection)?;
        }
        MyTagEdit::Remove(_) if table_exists(connection, "track_my_tags")? => {
            sql_query(
                "DELETE FROM track_my_tags WHERE tag_id = (SELECT id FROM my_tags WHERE folded = ?)
                       AND track_id IN (SELECT value FROM json_each(?))",
            )
            .bind::<Text, _>(folded)
            .bind::<Text, _>(ids)
            .execute(connection)?;
        }
        MyTagEdit::Remove(_) => {}
    }
    Ok(())
}

pub(super) fn carry_my_tags(
    connection: &mut SqliteConnection,
    canonical: i64,
    sources: &[i64],
) -> Result<()> {
    if table_exists(connection, "track_my_tags")? {
        sql_query("INSERT OR IGNORE INTO track_my_tags (track_id, tag_id)
                   SELECT ?, tag_id FROM track_my_tags WHERE track_id IN (SELECT value FROM json_each(?))")
            .bind::<BigInt, _>(canonical)
            .bind::<Text, _>(serde_json::to_string(sources)?)
            .execute(connection)?;
    }
    Ok(())
}
