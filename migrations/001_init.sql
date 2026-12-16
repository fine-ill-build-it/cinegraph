-- CineGraph unified initial schema (SQLite WAL + FTS5)

CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS app_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS movies (
    imdb_id TEXT PRIMARY KEY,
    tmdb_id INTEGER UNIQUE,
    title TEXT NOT NULL,
    original_title TEXT,
    year INTEGER,
    runtime_min INTEGER,
    genres_json TEXT NOT NULL DEFAULT '[]',
    countries_json TEXT NOT NULL DEFAULT '[]',
    original_lang TEXT,
    poster_path TEXT,
    backdrop_path TEXT,
    overview TEXT,
    tagline TEXT,
    certification TEXT,
    awards TEXT,
    box_office TEXT,
    tmdb_collection_id INTEGER,
    tmdb_collection_name TEXT,
    tmdb_collection_poster TEXT,
    imdb_rating REAL,
    imdb_votes INTEGER,
    tmdb_rating REAL,
    tmdb_votes INTEGER,
    rt_critic INTEGER,
    rt_audience INTEGER,
    metacritic INTEGER,
    composite_score REAL,
    critic_mean REAL,
    critic_stddev REAL,
    critic_iqr REAL,
    critic_count INTEGER NOT NULL DEFAULT 0,
    imdb_updated_at TEXT,
    tmdb_enriched_at TEXT,
    omdb_enriched_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_movies_composite_score ON movies(composite_score DESC, imdb_id ASC);
CREATE INDEX IF NOT EXISTS idx_movies_composite_votes ON movies(composite_score DESC, imdb_votes DESC, imdb_id ASC);
CREATE INDEX IF NOT EXISTS idx_movies_year ON movies(year);
CREATE INDEX IF NOT EXISTS idx_movies_imdb_votes ON movies(imdb_votes DESC);
CREATE INDEX IF NOT EXISTS idx_movies_imdb_rating ON movies(imdb_rating DESC);
CREATE INDEX IF NOT EXISTS idx_movies_critic_stddev ON movies(critic_stddev DESC);
CREATE INDEX IF NOT EXISTS idx_movies_title_lower ON movies(lower(title));
CREATE INDEX IF NOT EXISTS idx_movies_critic_count ON movies(critic_count DESC) WHERE critic_count > 0;
CREATE INDEX IF NOT EXISTS idx_movies_imdb_updated_at ON movies(imdb_updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_movies_runtime_score ON movies(composite_score DESC, runtime_min) WHERE runtime_min IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_movies_tmdb_enrich_queue ON movies(composite_score DESC, imdb_votes DESC) WHERE tmdb_enriched_at IS NULL;
CREATE INDEX IF NOT EXISTS idx_movies_tmdb_collection_id ON movies(tmdb_collection_id) WHERE tmdb_collection_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS people (
    tmdb_person_id INTEGER PRIMARY KEY,
    imdb_nconst TEXT,
    name TEXT NOT NULL,
    profile_path TEXT
);

CREATE INDEX IF NOT EXISTS idx_people_imdb_nconst ON people(imdb_nconst);

CREATE TABLE IF NOT EXISTS movie_credits (
    imdb_id TEXT NOT NULL,
    tmdb_person_id INTEGER NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('director', 'cinematographer', 'composer', 'writer', 'editor', 'cast')),
    billing_order INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (imdb_id, tmdb_person_id, role),
    FOREIGN KEY (imdb_id) REFERENCES movies(imdb_id) ON DELETE CASCADE,
    FOREIGN KEY (tmdb_person_id) REFERENCES people(tmdb_person_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_movie_credits_person ON movie_credits(tmdb_person_id, role, imdb_id);
CREATE INDEX IF NOT EXISTS idx_movie_credits_imdb ON movie_credits(imdb_id, role, billing_order);
CREATE INDEX IF NOT EXISTS idx_movie_credits_role_imdb ON movie_credits(role, imdb_id, billing_order);

CREATE TABLE IF NOT EXISTS movie_keywords (
    imdb_id TEXT NOT NULL,
    keyword_id INTEGER NOT NULL,
    keyword_name TEXT NOT NULL,
    PRIMARY KEY (imdb_id, keyword_id),
    FOREIGN KEY (imdb_id) REFERENCES movies(imdb_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_movie_keywords_keyword ON movie_keywords(keyword_id, imdb_id);

CREATE TABLE IF NOT EXISTS critics (
    critic_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    publication TEXT,
    feed_url TEXT,
    scored_count INTEGER NOT NULL DEFAULT 0,
    mean_score REAL,
    stddev_score REAL
);

CREATE TABLE IF NOT EXISTS critic_reviews (
    critic_id TEXT NOT NULL,
    imdb_id TEXT NOT NULL,
    score_0_100 REAL NOT NULL,
    original_grade TEXT,
    review_url TEXT,
    published_at TEXT,
    PRIMARY KEY (critic_id, imdb_id),
    FOREIGN KEY (critic_id) REFERENCES critics(critic_id) ON DELETE CASCADE,
    FOREIGN KEY (imdb_id) REFERENCES movies(imdb_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_critic_reviews_imdb ON critic_reviews(imdb_id, score_0_100 DESC);

CREATE TABLE IF NOT EXISTS user_ratings (
    imdb_id TEXT PRIMARY KEY,
    score_0_100 REAL,
    skipped INTEGER NOT NULL DEFAULT 0,
    source TEXT NOT NULL DEFAULT 'manual' CHECK (source IN ('quiz', 'jellyfin', 'letterboxd', 'manual')),
    rated_at TEXT NOT NULL,
    FOREIGN KEY (imdb_id) REFERENCES movies(imdb_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS library_state (
    imdb_id TEXT PRIMARY KEY,
    tmdb_id INTEGER,
    in_arr INTEGER NOT NULL DEFAULT 0,
    arr_source TEXT CHECK (arr_source IS NULL OR arr_source IN ('radarr', 'scryer')),
    arr_id TEXT,
    monitored INTEGER NOT NULL DEFAULT 0,
    has_file INTEGER NOT NULL DEFAULT 0,
    is_downloading INTEGER NOT NULL DEFAULT 0,
    is_available INTEGER NOT NULL DEFAULT 1,
    release_status TEXT,
    home_release_date TEXT,
    resolution TEXT,
    quality_profile_id TEXT,
    quality_profile_name TEXT,
    file_edition TEXT,
    file_runtime_min INTEGER,
    relative_path TEXT,
    size_on_disk_bytes INTEGER,
    quality_name TEXT,
    quality_rank INTEGER NOT NULL DEFAULT 0,
    hdr_format TEXT,
    audio_format TEXT,
    audio_languages_json TEXT NOT NULL DEFAULT '[]',
    subtitle_languages_json TEXT NOT NULL DEFAULT '[]',
    date_added TEXT,
    jellyfin_id TEXT,
    media_source TEXT,
    media_url TEXT,
    watched INTEGER NOT NULL DEFAULT 0,
    play_count INTEGER NOT NULL DEFAULT 0,
    jellyfin_favorite INTEGER NOT NULL DEFAULT 0,
    jellyfin_tags_json TEXT NOT NULL DEFAULT '[]',
    synced_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS library_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    imdb_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    old_value TEXT,
    new_value TEXT,
    detected_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_library_events_detected_at
    ON library_events(detected_at DESC, id DESC);

CREATE TABLE IF NOT EXISTS transfer_guides (
    imdb_id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    year INTEGER,
    video_tier TEXT NOT NULL CHECK (video_tier IN (
        '4k_reference', '4k_worth_it', 'upscale_2k_di_great_hdr',
        '4k_botched_stay_1080p', 'no_official_4k_stay_1080p',
        '1080p_space_saver', '1080p_best_available'
    )),
    hdr_verdict TEXT NOT NULL DEFAULT 'none' CHECK (hdr_verdict IN (
        'dv_reference', 'hdr10_reference', 'dim_or_fake_hdr',
        'sdr_preferred', 'color_revision_warning', 'none'
    )),
    audio_verdict TEXT NOT NULL DEFAULT 'none' CHECK (audio_verdict IN (
        'atmos_reference', 'dtsx_reference', 'lossless_51_reference',
        'original_mix_preferred', 'filtered_bass_warning', 'none'
    )),
    recommended_edition TEXT,
    avoid_editions_json TEXT NOT NULL DEFAULT '[]',
    edition_note TEXT,
    aspect_ratio_verdict TEXT NOT NULL DEFAULT 'standard' CHECK (aspect_ratio_verdict IN (
        'imax_switching', 'open_matte_available', 'standard'
    )),
    aspect_note TEXT,
    three_d_verdict TEXT NOT NULL DEFAULT 'none' CHECK (three_d_verdict IN (
        'native_3d_reference', 'good_conversion', 'fake_3d_skip', 'none'
    )),
    transfer_note TEXT NOT NULL,
    sources_json TEXT NOT NULL DEFAULT '[]',
    source_origin TEXT NOT NULL DEFAULT 'bundled',
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_transfer_guides_video_tier ON transfer_guides(video_tier);
CREATE INDEX IF NOT EXISTS idx_transfer_guides_hdr ON transfer_guides(hdr_verdict);
CREATE INDEX IF NOT EXISTS idx_transfer_guides_audio ON transfer_guides(audio_verdict);
CREATE INDEX IF NOT EXISTS idx_transfer_guides_3d ON transfer_guides(three_d_verdict);

CREATE INDEX IF NOT EXISTS idx_library_state_tmdb_id ON library_state(tmdb_id);
CREATE INDEX IF NOT EXISTS idx_library_state_arr_flags ON library_state(in_arr, has_file, is_downloading);
CREATE INDEX IF NOT EXISTS idx_library_state_sync_drift ON library_state(in_arr, has_file, jellyfin_id);
CREATE INDEX IF NOT EXISTS idx_library_state_watched ON library_state(watched, has_file);
CREATE INDEX IF NOT EXISTS idx_library_state_quality_rank ON library_state(quality_rank DESC, size_on_disk_bytes DESC);
CREATE INDEX IF NOT EXISTS idx_library_state_size ON library_state(size_on_disk_bytes DESC);
CREATE INDEX IF NOT EXISTS idx_library_state_disk_hogs ON library_state(size_on_disk_bytes DESC, imdb_id ASC) WHERE has_file = 1 AND size_on_disk_bytes > 0;
CREATE INDEX IF NOT EXISTS idx_library_state_missing_monitored ON library_state(is_available, imdb_id) WHERE in_arr = 1 AND monitored = 1 AND has_file = 0 AND is_downloading = 0;
CREATE INDEX IF NOT EXISTS idx_library_state_arr_source ON library_state(arr_source) WHERE arr_source IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_library_state_foreign_audio ON library_state(has_file, imdb_id) WHERE has_file = 1 AND audio_languages_json != '[]';
CREATE INDEX IF NOT EXISTS idx_library_state_unwatched_owned ON library_state(imdb_id) WHERE watched = 0 AND (has_file = 1 OR jellyfin_id IS NOT NULL);

CREATE TABLE IF NOT EXISTS auto_pull_rules (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    rule_json TEXT NOT NULL,
    last_run_at TEXT
);

CREATE TABLE IF NOT EXISTS genome_overrides (
    feature_key TEXT PRIMARY KEY,
    feature_type TEXT NOT NULL,
    label TEXT NOT NULL,
    multiplier REAL NOT NULL DEFAULT 1.0,
    muted INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS saved_views (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    description TEXT,
    filter_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS jellyfin_collection_syncs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_kind TEXT NOT NULL CHECK (source_kind IN ('saved_view', 'canon', 'following', 'jellyfin_native')),
    source_key TEXT NOT NULL,
    collection_name TEXT NOT NULL,
    jellyfin_collection_id TEXT,
    sync_mode TEXT NOT NULL DEFAULT 'two_way' CHECK (sync_mode IN ('two_way', 'push_mirror', 'pull_only')),
    enabled INTEGER NOT NULL DEFAULT 1,
    auto_sync INTEGER NOT NULL DEFAULT 1,
    last_synced_at TEXT,
    last_item_count INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    last_synced_ids_json TEXT NOT NULL DEFAULT '[]',
    pinned_jellyfin_ids_json TEXT NOT NULL DEFAULT '[]',
    excluded_jellyfin_ids_json TEXT NOT NULL DEFAULT '[]',
    UNIQUE(source_kind, source_key)
);

CREATE TABLE IF NOT EXISTS movie_tmdb_links (
    imdb_id TEXT NOT NULL,
    target_tmdb_id INTEGER NOT NULL,
    rank INTEGER NOT NULL,
    PRIMARY KEY (imdb_id, target_tmdb_id),
    FOREIGN KEY (imdb_id) REFERENCES movies(imdb_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_movie_tmdb_links_target ON movie_tmdb_links(target_tmdb_id);

CREATE VIRTUAL TABLE IF NOT EXISTS movies_fts USING fts5(
    imdb_id UNINDEXED,
    title,
    original_title,
    credits_text,
    tokenize = 'unicode61 remove_diacritics 2'
);
