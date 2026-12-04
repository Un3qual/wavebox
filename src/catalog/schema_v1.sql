CREATE TABLE sources (
    id INTEGER PRIMARY KEY,
    xml_path TEXT NOT NULL UNIQUE
);

CREATE TABLE playlists (
    id INTEGER PRIMARY KEY,
    source_id INTEGER NOT NULL REFERENCES sources(id),
    path_json TEXT NOT NULL,
    UNIQUE (source_id, path_json)
);

CREATE TABLE tracks (
    id INTEGER PRIMARY KEY,
    source_id INTEGER NOT NULL REFERENCES sources(id),
    external_key TEXT NOT NULL,
    title TEXT,
    artist TEXT,
    album TEXT,
    location TEXT NOT NULL,
    local_path TEXT,
    UNIQUE (source_id, external_key)
);

CREATE TABLE playlist_entries (
    playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position >= 0),
    track_id INTEGER NOT NULL REFERENCES tracks(id),
    PRIMARY KEY (playlist_id, position)
);

CREATE TABLE position_marks (
    track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
    name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('cue', 'loop')),
    slot INTEGER CHECK (slot >= 0),
    start_us INTEGER NOT NULL CHECK (start_us >= 0),
    end_us INTEGER,
    PRIMARY KEY (track_id, ordinal),
    CHECK ((kind = 'cue' AND end_us IS NULL) OR
        (kind = 'loop' AND end_us IS NOT NULL AND end_us > start_us))
);

CREATE TABLE grid_anchors (
    track_id INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
    start_us INTEGER NOT NULL,
    bpm REAL NOT NULL CHECK (bpm > 0),
    meter TEXT NOT NULL,
    beat INTEGER NOT NULL CHECK (beat > 0),
    PRIMARY KEY (track_id, ordinal)
);
