-- Track metadata and preparation

CREATE TABLE IF NOT EXISTS track_metadata_edits (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    title TEXT, artist TEXT, album TEXT, genre TEXT, comment TEXT,
    rating INTEGER CHECK (rating BETWEEN 0 AND 5)
);

CREATE TABLE IF NOT EXISTS track_source_metadata (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    genre TEXT, comment TEXT, rating INTEGER CHECK (rating BETWEEN 0 AND 5)
);
CREATE TABLE IF NOT EXISTS track_source_tempos (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    bpm REAL NOT NULL CHECK (bpm > 0)
);
CREATE TABLE IF NOT EXISTS track_added_dates (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    day TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS record_track_date_added AFTER INSERT ON tracks BEGIN
    INSERT INTO track_added_dates (track_id, day) VALUES (new.id, CURRENT_DATE);
END;

CREATE TABLE IF NOT EXISTS track_colors (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    source_id INTEGER CHECK (source_id BETWEEN 1 AND 8),
    edited_id INTEGER CHECK (edited_id BETWEEN 0 AND 8)
);

CREATE TABLE IF NOT EXISTS track_keys (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    code INTEGER NOT NULL CHECK (code BETWEEN 0 AND 23)
);

CREATE TABLE IF NOT EXISTS source_mark_colors (
    track_id INTEGER NOT NULL,
    ordinal INTEGER NOT NULL,
    color_json TEXT NOT NULL CHECK (json_valid(color_json)),
    PRIMARY KEY (track_id, ordinal),
    FOREIGN KEY (track_id, ordinal) REFERENCES position_marks(track_id, ordinal) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS preparation_edits (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    marks_json TEXT CHECK (json_valid(marks_json)),
    grid_json TEXT CHECK (json_valid(grid_json))
);

CREATE TABLE IF NOT EXISTS track_analysis_locks (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS track_censor_regions (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    regions_json TEXT NOT NULL CHECK (json_valid(regions_json))
);

CREATE TABLE IF NOT EXISTS track_structure_labels (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    labels_json TEXT NOT NULL CHECK (json_valid(labels_json))
);

CREATE TABLE IF NOT EXISTS track_artwork (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    image BLOB CHECK (length(image) BETWEEN 1 AND 8388608)
);

CREATE TABLE IF NOT EXISTS duplicate_track_aliases (
    alias_id INTEGER PRIMARY KEY REFERENCES tracks(id),
    canonical_id INTEGER NOT NULL REFERENCES tracks(id),
    fingerprint BLOB NOT NULL CHECK (length(fingerprint) = 32),
    CHECK (alias_id != canonical_id)
);
CREATE INDEX IF NOT EXISTS duplicate_tracks_by_canonical ON duplicate_track_aliases(canonical_id);

-- Playlist membership and organization

CREATE TABLE IF NOT EXISTS native_playlist_folders (path_json TEXT PRIMARY KEY NOT NULL);

CREATE INDEX IF NOT EXISTS tracks_by_local_path ON tracks(local_path);

CREATE TABLE IF NOT EXISTS rekordbox_playlist_order (
    playlist_id INTEGER PRIMARY KEY REFERENCES playlists(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position >= 0)
);

CREATE TABLE IF NOT EXISTS rekordbox_track_metadata (
    track_id INTEGER PRIMARY KEY REFERENCES tracks(id) ON DELETE CASCADE,
    date_added TEXT, label TEXT, play_count INTEGER CHECK (play_count >= 0)
);

CREATE TABLE IF NOT EXISTS smart_playlist_rules (
    playlist_id INTEGER PRIMARY KEY REFERENCES playlists(id) ON DELETE CASCADE,
    rules_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS rekordbox_smart_rules (
    playlist_id INTEGER PRIMARY KEY REFERENCES playlists(id) ON DELETE CASCADE,
    rules_json TEXT
);

CREATE TABLE IF NOT EXISTS my_tags (
    id INTEGER PRIMARY KEY, name TEXT NOT NULL, folded TEXT NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS track_my_tags (
    track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    tag_id INTEGER NOT NULL REFERENCES my_tags(id) ON DELETE CASCADE,
    PRIMARY KEY (track_id, tag_id)
);

CREATE TABLE IF NOT EXISTS my_tag_categories (
    id INTEGER PRIMARY KEY, name TEXT NOT NULL, folded TEXT NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS my_tag_groups (
    tag_id INTEGER PRIMARY KEY REFERENCES my_tags(id) ON DELETE CASCADE,
    category_id INTEGER NOT NULL REFERENCES my_tag_categories(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS matching_tracks (
    low_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    high_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    PRIMARY KEY(low_id, high_id),
    CHECK(low_id < high_id)
);

CREATE TABLE IF NOT EXISTS playlist_palette_slots (
    palette INTEGER NOT NULL CHECK(palette BETWEEN 0 AND 3),
    slot INTEGER NOT NULL CHECK(slot BETWEEN 0 AND 3),
    playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    PRIMARY KEY(palette, slot)
);

CREATE TABLE IF NOT EXISTS usb_playlist_selections (
    volume_uuid TEXT PRIMARY KEY,
    playlist_ids TEXT NOT NULL CHECK (json_valid(playlist_ids))
);

-- Performance

CREATE TABLE IF NOT EXISTS cue_banks (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL COLLATE NOCASE UNIQUE,
    slots_json TEXT NOT NULL CHECK (json_valid(slots_json))
);

CREATE TABLE IF NOT EXISTS crossfader_preferences (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    preferences_json TEXT NOT NULL CHECK (json_valid(preferences_json))
);

CREATE TABLE IF NOT EXISTS rehearsal_cues (
    outgoing_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    incoming_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    exit_us INTEGER NOT NULL CHECK (exit_us >= 0),
    entry_us INTEGER NOT NULL CHECK (entry_us >= 0),
    PRIMARY KEY (outgoing_id, incoming_id)
);

CREATE TABLE IF NOT EXISTS performance_pad_order (
    mode INTEGER PRIMARY KEY CHECK (mode IN (0, 1)),
    pad_order BLOB NOT NULL CHECK (length(pad_order) = 8)
);

CREATE TABLE IF NOT EXISTS sampler_bank_pads (
    bank INTEGER NOT NULL CHECK (bank BETWEEN 0 AND 3),
    pad INTEGER NOT NULL CHECK (pad BETWEEN 0 AND 15),
    track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    playback_mode INTEGER NOT NULL DEFAULT 0 CHECK (playback_mode BETWEEN 0 AND 2),
    start_us INTEGER NOT NULL DEFAULT 0 CHECK (start_us >= 0),
    end_us INTEGER CHECK (end_us > start_us),
    gain INTEGER NOT NULL DEFAULT 100 CHECK (gain BETWEEN 0 AND 150),
    beat_sync INTEGER NOT NULL DEFAULT 0 CHECK (beat_sync IN (0, 1)),
    PRIMARY KEY (bank, pad)
);

CREATE TABLE IF NOT EXISTS sampler_patterns (
    slot INTEGER PRIMARY KEY CHECK (slot BETWEEN 0 AND 3),
    tempo INTEGER NOT NULL CHECK (tempo BETWEEN 60 AND 200),
    bars INTEGER NOT NULL CHECK (bars IN (1, 2, 4)),
    steps BLOB NOT NULL CHECK (length(steps) = bars * 32 OR (bars = 1 AND length(steps) = 16))
);

CREATE VIEW catalog_track_rows AS
SELECT t.id,
    nullif(coalesce(me.title, nullif(t.title, ''), (
        SELECT alt.title FROM duplicate_track_aliases a JOIN tracks alt ON alt.id = a.alias_id
        WHERE a.canonical_id = t.id AND nullif(alt.title, '') IS NOT NULL
        ORDER BY a.alias_id LIMIT 1)), '') AS title,
    nullif(coalesce(me.artist, nullif(t.artist, ''), (
        SELECT alt.artist FROM duplicate_track_aliases a JOIN tracks alt ON alt.id = a.alias_id
        WHERE a.canonical_id = t.id AND nullif(alt.artist, '') IS NOT NULL
        ORDER BY a.alias_id LIMIT 1)), '') AS artist,
    nullif(coalesce(me.album, nullif(t.album, ''), (
        SELECT alt.album FROM duplicate_track_aliases a JOIN tracks alt ON alt.id = a.alias_id
        WHERE a.canonical_id = t.id AND nullif(alt.album, '') IS NOT NULL
        ORDER BY a.alias_id LIMIT 1)), '') AS album,
    nullif(coalesce(me.genre, nullif(sm.genre, ''), (
        SELECT asm.genre FROM duplicate_track_aliases a JOIN track_source_metadata asm ON asm.track_id = a.alias_id
        WHERE a.canonical_id = t.id AND nullif(asm.genre, '') IS NOT NULL
        ORDER BY a.alias_id LIMIT 1)), '') AS genre,
    nullif(coalesce(me.comment, nullif(sm.comment, ''), (
        SELECT asm.comment FROM duplicate_track_aliases a JOIN track_source_metadata asm ON asm.track_id = a.alias_id
        WHERE a.canonical_id = t.id AND nullif(asm.comment, '') IS NOT NULL
        ORDER BY a.alias_id LIMIT 1)), '') AS comment,
    nullif(coalesce(me.rating, nullif(sm.rating, 0), (
        SELECT asm.rating FROM duplicate_track_aliases a JOIN track_source_metadata asm ON asm.track_id = a.alias_id
        WHERE a.canonical_id = t.id AND nullif(asm.rating, 0) IS NOT NULL
        ORDER BY a.alias_id LIMIT 1)), 0) AS rating,
    nullif(coalesce(tc.edited_id, tc.source_id, (
        SELECT ac.source_id FROM duplicate_track_aliases a JOIN track_colors ac ON ac.track_id = a.alias_id
        WHERE a.canonical_id = t.id AND ac.source_id IS NOT NULL ORDER BY a.alias_id LIMIT 1)), 0) AS color_id,
    (SELECT json_group_array(name) FROM (
        SELECT mt.name FROM track_my_tags tt JOIN my_tags mt ON mt.id = tt.tag_id
        WHERE tt.track_id = t.id ORDER BY mt.folded)) AS my_tags,
    t.location,
    t.local_path,
    coalesce(CASE WHEN ep.grid_json IS NULL THEN
        (SELECT bpm FROM grid_anchors WHERE track_id = t.id ORDER BY ordinal LIMIT 1)
        ELSE json_extract(ep.grid_json, '$[0].bpm') END, tempo.bpm) AS bpm,
    tempo.bpm AS source_bpm,
    (SELECT code FROM track_keys WHERE track_id = t.id) AS key_code,
    CASE WHEN rb.track_id IS NULL THEN added.day ELSE rb.date_added END AS date_added,
    EXISTS(SELECT 1 FROM track_analysis_locks WHERE track_id = t.id) AS analysis_locked,
    rb.label,
    rb.play_count
FROM tracks t
LEFT JOIN preparation_edits ep ON ep.track_id = t.id
LEFT JOIN track_source_metadata sm ON sm.track_id = t.id
LEFT JOIN track_metadata_edits me ON me.track_id = t.id
LEFT JOIN track_colors tc ON tc.track_id = t.id
LEFT JOIN track_source_tempos tempo ON tempo.track_id = t.id
LEFT JOIN track_added_dates added ON added.track_id = t.id
LEFT JOIN rekordbox_track_metadata rb ON rb.track_id = t.id
WHERE NOT EXISTS (SELECT 1 FROM duplicate_track_aliases WHERE alias_id = t.id);
