use std::{collections::BTreeSet, path::Path};

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl, SqliteConnection,
    connection::SimpleConnection,
    deserialize::{self, FromSql},
    sql_query,
    sql_types::{BigInt, Nullable, Text},
    sqlite::SqliteValue,
};

use super::{
    Result, invalid,
    metadata::table_exists,
    sqlite::{Id, open_read_only, write_catalog},
};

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
        validate_name(self.name()).map(|_| ())
    }
}

fn validate_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().any(char::is_control) || name.encode_utf16().count() > 512 {
        Err(invalid("Enter a valid My Tag or category name").into())
    } else {
        Ok(name)
    }
}

#[derive(Debug, Eq, PartialEq, QueryableByName)]
pub struct MyTagCategory {
    #[diesel(sql_type = BigInt)]
    pub id: i64,
    #[diesel(sql_type = Text)]
    pub name: String,
}

#[derive(Debug, Eq, PartialEq, QueryableByName)]
pub struct MyTag {
    #[diesel(sql_type = BigInt)]
    pub id: i64,
    #[diesel(sql_type = Text)]
    pub name: String,
    #[diesel(sql_type = Nullable<BigInt>)]
    pub category: Option<i64>,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct MyTagLibrary {
    pub categories: Vec<MyTagCategory>,
    pub tags: Vec<MyTag>,
}

pub enum MyTagLibraryEdit {
    CreateCategory(String),
    RenameCategory { category: i64, name: String },
    RemoveCategory(i64),
    CreateTag { name: String, category: Option<i64> },
    GroupTag { tag: i64, category: Option<i64> },
}

/// Read the catalog's My Tag names and categories. Older flat tags are uncategorized.
pub fn catalog_my_tags(path: &Path) -> Result<MyTagLibrary> {
    if !path.try_exists()? {
        return Ok(MyTagLibrary::default());
    }
    open_read_only(path)?.transaction(read_library_in)
}

/// Update My Tag organization without changing any track assignments.
pub fn edit_catalog_my_tags(path: &Path, edit: &MyTagLibraryEdit) -> Result<MyTagLibrary> {
    write_catalog(path, |connection| {
        ensure_tags(connection)?;
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS my_tag_categories (
                id INTEGER PRIMARY KEY, name TEXT NOT NULL, folded TEXT NOT NULL UNIQUE
             );
             CREATE TABLE IF NOT EXISTS my_tag_groups (
                tag_id INTEGER PRIMARY KEY REFERENCES my_tags(id) ON DELETE CASCADE,
                category_id INTEGER NOT NULL REFERENCES my_tag_categories(id) ON DELETE CASCADE
             );",
        )?;
        match edit {
            MyTagLibraryEdit::CreateCategory(name) => {
                let name = validate_name(name)?;
                let inserted = sql_query(
                    "INSERT INTO my_tag_categories (name, folded) VALUES (?, ?)
                     ON CONFLICT (folded) DO NOTHING",
                )
                .bind::<Text, _>(name)
                .bind::<Text, _>(name.to_lowercase())
                .execute(connection)?;
                if inserted == 0 {
                    return Err(invalid("A category with this name already exists").into());
                }
            }
            MyTagLibraryEdit::RenameCategory { category, name } => {
                let name = validate_name(name)?;
                let renamed = sql_query(
                    "UPDATE OR IGNORE my_tag_categories SET name = ?, folded = ? WHERE id = ?",
                )
                .bind::<Text, _>(name)
                .bind::<Text, _>(name.to_lowercase())
                .bind::<BigInt, _>(category)
                .execute(connection)?;
                if renamed == 0 {
                    return Err(
                        invalid("This category is unavailable or the name is in use").into(),
                    );
                }
            }
            MyTagLibraryEdit::RemoveCategory(category) => {
                sql_query("DELETE FROM my_tag_categories WHERE id = ?")
                    .bind::<BigInt, _>(category)
                    .execute(connection)?;
            }
            MyTagLibraryEdit::CreateTag { name, category } => {
                let name = validate_name(name)?;
                let tag = sql_query(
                    "INSERT INTO my_tags (name, folded) VALUES (?, ?)
                     ON CONFLICT (folded) DO NOTHING RETURNING id",
                )
                .bind::<Text, _>(name)
                .bind::<Text, _>(name.to_lowercase())
                .get_result::<Id>(connection)
                .optional()?
                .ok_or_else(|| invalid("A My Tag with this name already exists"))?;
                group_tag(connection, tag.id, *category)?;
            }
            MyTagLibraryEdit::GroupTag { tag, category } => {
                group_tag(connection, *tag, *category)?;
            }
        }
        read_library_in(connection)
    })
}

fn group_tag(connection: &mut SqliteConnection, tag: i64, category: Option<i64>) -> Result<()> {
    if let Some(category) = category {
        sql_query(
            "INSERT INTO my_tag_groups (tag_id, category_id) VALUES (?, ?)
             ON CONFLICT (tag_id) DO UPDATE SET category_id = excluded.category_id",
        )
        .bind::<BigInt, _>(tag)
        .bind::<BigInt, _>(category)
        .execute(connection)?;
    } else {
        sql_query("DELETE FROM my_tag_groups WHERE tag_id = ?")
            .bind::<BigInt, _>(tag)
            .execute(connection)?;
    }
    Ok(())
}

fn read_library_in(connection: &mut SqliteConnection) -> Result<MyTagLibrary> {
    if !table_exists(connection, "my_tags")? {
        return Ok(MyTagLibrary::default());
    }
    let grouped = table_exists(connection, "my_tag_categories")?;
    let categories = if grouped {
        sql_query("SELECT id, name FROM my_tag_categories ORDER BY folded").load(connection)?
    } else {
        Vec::new()
    };
    let query = if grouped {
        "SELECT t.id, t.name, g.category_id AS category FROM my_tags t
         LEFT JOIN my_tag_groups g ON g.tag_id = t.id ORDER BY t.folded"
    } else {
        "SELECT id, name, NULL AS category FROM my_tags ORDER BY folded"
    };
    let tags = sql_query(query).load(connection)?;
    Ok(MyTagLibrary { categories, tags })
}

fn ensure_tags(connection: &mut SqliteConnection) -> Result<()> {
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
    Ok(())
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
            ensure_tags(connection)?;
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
