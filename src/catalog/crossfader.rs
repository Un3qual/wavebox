use std::path::Path;

use diesel::{
    OptionalExtension, QueryableByName, RunQueryDsl, connection::SimpleConnection, sql_query,
    sql_types::Text,
};
use serde::{Deserialize, Serialize};

use super::{
    Result,
    metadata::table_exists,
    sqlite::{open_read_only, update_catalog},
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CrossfaderAssignment {
    A,
    Thru,
    B,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CrossfaderCurve {
    #[default]
    Linear,
    EqualPower,
    Cut,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(crate) struct CrossfaderPreferences {
    pub curve: CrossfaderCurve,
    pub assignments: [CrossfaderAssignment; 4],
}

impl Default for CrossfaderPreferences {
    fn default() -> Self {
        use CrossfaderAssignment::{A, B};
        Self {
            curve: CrossfaderCurve::Linear,
            assignments: [A, B, A, B],
        }
    }
}

impl CrossfaderPreferences {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let mut connection = open_read_only(path)?;
        if !table_exists(&mut connection, "crossfader_preferences")? {
            return Ok(Self::default());
        }
        #[derive(QueryableByName)]
        struct Stored {
            #[diesel(sql_type = Text)]
            preferences_json: String,
        }
        match sql_query("SELECT preferences_json FROM crossfader_preferences WHERE id = 1")
            .get_result::<Stored>(&mut connection)
            .optional()?
        {
            Some(row) => Ok(serde_json::from_str(&row.preferences_json)?),
            None => Ok(Self::default()),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if !path.try_exists()? {
            return Ok(());
        }
        update_catalog(path, |connection| {
            connection.batch_execute(
                "CREATE TABLE IF NOT EXISTS crossfader_preferences (
                    id INTEGER PRIMARY KEY CHECK (id = 1),
                    preferences_json TEXT NOT NULL CHECK (json_valid(preferences_json))
                )",
            )?;
            sql_query(
                "INSERT INTO crossfader_preferences (id, preferences_json) VALUES (1, ?)
                    ON CONFLICT(id) DO UPDATE SET preferences_json = excluded.preferences_json",
            )
            .bind::<Text, _>(serde_json::to_string(self)?)
            .execute(connection)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crossfader_preferences_reopen_per_catalog_with_legacy_defaults() -> Result<()> {
        use CrossfaderAssignment::{A, B, Thru};
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("Mixer.sqlite");
        let other = directory.path().join("Other.sqlite");
        let defaults = CrossfaderPreferences::default();
        let settings = CrossfaderPreferences {
            curve: CrossfaderCurve::Cut,
            assignments: [B, Thru, A, Thru],
        };
        settings.save(&path)?;
        assert!(!path.exists());
        crate::create_native_playlist(&path, "Performance")?;
        crate::create_native_playlist(&other, "Local")?;
        assert_eq!(CrossfaderPreferences::load(&path)?, defaults);
        settings.save(&path)?;
        assert_eq!(CrossfaderPreferences::load(&path)?, settings);
        assert_eq!(CrossfaderPreferences::load(&other)?, defaults);
        defaults.save(&path)?;
        assert_eq!(CrossfaderPreferences::load(&path)?, defaults);
        Ok(())
    }
}
