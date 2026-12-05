use std::path::Path;

use diesel::{
    Connection, OptionalExtension, QueryableByName, RunQueryDsl,
    connection::SimpleConnection,
    sql_query,
    sql_types::{BigInt, Binary, Nullable, Text},
};
use symphonia::core::meta::{Limit, MetadataOptions, StandardVisualKey, Visual};

use super::{
    Result,
    duplicates::resolve_duplicate_id,
    invalid,
    metadata::table_exists,
    native::probe_container,
    sqlite::{Id, open_read_only, update_catalog},
};

const MAX_ARTWORK_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArtworkFormat {
    Png,
    Jpeg,
}

impl ArtworkFormat {
    fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(Self::Jpeg)
        } else {
            None
        }
    }
}

/// An encoded cover image that can travel with the catalog.
#[derive(Debug, Eq, PartialEq)]
pub struct ArtworkImage {
    format: ArtworkFormat,
    bytes: Vec<u8>,
}

impl ArtworkImage {
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        if bytes.len() > MAX_ARTWORK_BYTES {
            return Err(invalid("Artwork exceeds 8 MiB").into());
        }
        let format = ArtworkFormat::from_bytes(&bytes)
            .ok_or_else(|| invalid("Choose a PNG or JPEG image"))?;
        Ok(Self { format, bytes })
    }

    pub fn format(&self) -> ArtworkFormat {
        self.format
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn from_file(path: &Path) -> Result<Self> {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(MAX_ARTWORK_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        Self::from_bytes(bytes)
    }
}

pub enum ArtworkEdit<'a> {
    Set(&'a ArtworkImage),
    Hide,
    UseEmbedded,
}

#[derive(QueryableByName)]
struct StoredArtwork {
    #[diesel(sql_type = Nullable<Binary>)]
    image: Option<Vec<u8>>,
}

/// Read the effective cover. When the catalog has no override it uses the embedded cover, if any.
pub fn catalog_track_artwork(catalog: &Path, id: i64) -> Result<Option<ArtworkImage>> {
    #[derive(QueryableByName)]
    struct Media {
        #[diesel(sql_type = Nullable<Text>)]
        local_path: Option<String>,
    }

    let (media, artwork) = open_read_only(catalog)?.transaction(|connection| {
        let id = resolve_duplicate_id(connection, id)?;
        let media = sql_query("SELECT local_path FROM tracks WHERE id = ?")
            .bind::<BigInt, _>(id)
            .get_result::<Media>(connection)?;
        let artwork = if table_exists(connection, "track_artwork")? {
            sql_query("SELECT image FROM track_artwork WHERE track_id = ?")
                .bind::<BigInt, _>(id)
                .get_result::<StoredArtwork>(connection)
                .optional()?
        } else {
            None
        };
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>((media, artwork))
    })?;
    if let Some(artwork) = artwork {
        return artwork.image.map(ArtworkImage::from_bytes).transpose();
    }
    Ok(media
        .local_path
        .as_deref()
        .and_then(|path| embedded_artwork(Path::new(path))))
}

/// Replace, hide, or restore a track's embedded cover using only the catalog.
pub fn edit_track_artwork(catalog: &Path, id: i64, edit: ArtworkEdit<'_>) -> Result<()> {
    update_catalog(catalog, |connection| {
        super::duplicates::ensure_active_track(connection, id)?;
        sql_query("SELECT id FROM tracks WHERE id = ?")
            .bind::<BigInt, _>(id)
            .get_result::<Id>(connection)?;
        let image = match edit {
            ArtworkEdit::Set(image) => Some(image.bytes()),
            ArtworkEdit::Hide => None,
            ArtworkEdit::UseEmbedded => {
                if table_exists(connection, "track_artwork")? {
                    sql_query("DELETE FROM track_artwork WHERE track_id = ?")
                        .bind::<BigInt, _>(id)
                        .execute(connection)?;
                }
                return Ok(());
            }
        };
        connection.batch_execute(
            "CREATE TABLE IF NOT EXISTS track_artwork (
                track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
                image BLOB CHECK (length(image) BETWEEN 1 AND 8388608)
            )",
        )?;
        sql_query(
            "INSERT INTO track_artwork (track_id, image) VALUES (?, ?)
                   ON CONFLICT (track_id) DO UPDATE SET image = excluded.image",
        )
        .bind::<BigInt, _>(id)
        .bind::<Nullable<Binary>, _>(image)
        .execute(connection)?;
        Ok(())
    })
}

fn embedded_artwork(path: &Path) -> Option<ArtworkImage> {
    let mut reader = probe_container(
        path,
        &MetadataOptions {
            limit_visual_bytes: Limit::Maximum(MAX_ARTWORK_BYTES),
            ..MetadataOptions::default()
        },
    )
    .ok()?;
    // Some container readers finish collecting metadata when the first packet is read.
    let _ = reader.format.next_packet();
    let mut format = reader.format.metadata();
    let mut probed = reader.metadata.get();
    let visuals = |visual: &&Visual| {
        visual
            .usage
            .is_none_or(|usage| usage == StandardVisualKey::FrontCover)
            && visual.data.len() <= MAX_ARTWORK_BYTES
            && ArtworkFormat::from_bytes(&visual.data).is_some()
    };
    let visual = format
        .skip_to_latest()
        .into_iter()
        .chain(probed.as_mut().and_then(|meta| meta.skip_to_latest()))
        .flat_map(|meta| meta.visuals())
        .filter(visuals)
        .max_by_key(|visual| visual.usage == Some(StandardVisualKey::FrontCover))?;
    ArtworkImage::from_bytes(visual.data.to_vec()).ok()
}
