// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

export interface ScoringWeights {
  imdb: number;
  tmdb: number;
  metacritic: number;
  rt_critic: number;
  rt_audience: number;
}

export interface LibraryInfo {
  in_arr: boolean;
  arr_source: string | null;
  arr_id: string | null;
  monitored: boolean;
  has_file: boolean;
  is_downloading: boolean;
  is_available?: boolean;
  release_status?: string | null;
  home_release_date?: string | null;
  resolution: string | null;
  quality_profile_id?: string | null;
  quality_profile_name?: string | null;
  file_edition?: string | null;
  file_runtime_min?: number | null;
  relative_path?: string | null;
  size_on_disk_bytes?: number | null;
  quality_name?: string | null;
  quality_rank?: number;
  hdr_format?: string | null;
  audio_format?: string | null;
  audio_languages?: string[];
  subtitle_languages?: string[];
  date_added?: string | null;
  arr_url?: string | null;
  jellyfin_id: string | null;
  jellyfin_url: string | null;
  media_source?: 'jellyfin' | 'plex' | 'emby' | string | null;
  watched: boolean;
  play_count: number;
  jellyfin_favorite: boolean;
  jellyfin_tags: string[];
}

export type VideoTier =
  | '4k_reference'
  | '4k_worth_it'
  | 'upscale_2k_di_great_hdr'
  | '4k_botched_stay_1080p'
  | 'no_official_4k_stay_1080p'
  | '1080p_space_saver'
  | '1080p_best_available';

export type HdrVerdict =
  | 'dv_reference'
  | 'hdr10_reference'
  | 'dim_or_fake_hdr'
  | 'sdr_preferred'
  | 'color_revision_warning'
  | 'none';

export type AudioVerdict =
  | 'atmos_reference'
  | 'dtsx_reference'
  | 'lossless_51_reference'
  | 'original_mix_preferred'
  | 'filtered_bass_warning'
  | 'none';

export type AspectRatioVerdict = 'imax_switching' | 'open_matte_available' | 'standard';

export type ThreeDVerdict = 'native_3d_reference' | 'good_conversion' | 'fake_3d_skip' | 'none';

export interface TransferSummary {
  video_tier: VideoTier;
  hdr_verdict: HdrVerdict;
  audio_verdict: AudioVerdict;
  recommended_edition: string | null;
  avoid_editions: string[];
  aspect_ratio_verdict: AspectRatioVerdict;
  three_d_verdict: ThreeDVerdict;
}

export interface TransferGuideEntry extends TransferSummary {
  imdb_id: string;
  title: string;
  year: number | null;
  edition_note: string | null;
  aspect_note: string | null;
  transfer_note: string;
  sources: string[];
}

export interface TransferBrowseItem extends TransferGuideEntry {
  tmdb_id: number | null;
  poster_path: string | null;
  composite_score: number | null;
  imdb_rating: number | null;
  source_origin: string;
  recommended_profile_id?: string | null;
  recommended_profile_name?: string | null;
  library: LibraryInfo;
}

export interface TransferProfileMappings {
  botched_4k_profile_id?: string | null;
  no_official_4k_profile_id?: string | null;
  space_saver_1080p_profile_id?: string | null;
  reference_4k_profile_id?: string | null;
  worth_it_4k_profile_id?: string | null;
  upscale_hdr_profile_id?: string | null;
  hd_1080p_profile_id?: string | null;
}

export interface TransfersPublicConfig {
  remote_url: string;
  profile_mappings: TransferProfileMappings;
}

export type AuditFlagKind =
  | 'botched_4k'
  | 'no_official_4k'
  | 'space_saver'
  | 'wrong_profile'
  | 'edition_mismatch'
  | 'upgrade_worthy'
  | 'below_hd'
  | 'original_audio_missing'
  | 'audio_or_hdr_note';

export interface AuditItem {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  poster_path: string | null;
  composite_score: number | null;
  flags: AuditFlagKind[];
  reasons: string[];
  detected_editions: string[];
  size_on_disk_bytes: number | null;
  estimated_savings_bytes: number;
  recommended_profile_id: string | null;
  recommended_profile_name: string | null;
  can_switch_profile: boolean;
  guide: TransferGuideEntry;
  library: LibraryInfo;
}

export interface QualityProfileOption {
  id: string;
  name: string;
  upgrade_allowed?: boolean;
  allows_2160p?: boolean;
  allows_1080p?: boolean;
  allows_remux?: boolean;
  can_auto_downgrade_from_4k?: boolean;
  can_auto_downgrade_from_remux?: boolean;
  summary?: string;
}

/**
 * Deterministically detects whether switching a movie with an existing file on disk to
 * `targetProfile` is a quality downgrade that Radarr's default profile priority ordering
 * refuses to perform via `MoviesSearch` alone.
 */
export function isDowngradeBlockedByRadarrOrder(
  file: {
    has_file: boolean;
    resolution?: string | null;
    quality_name?: string | null;
    quality_rank?: number | null;
  },
  targetProfile: QualityProfileOption | undefined,
): '4k_to_1080p' | 'remux_to_4k' | null {
  if (!file.has_file || !targetProfile) return null;
  const resLower = (file.resolution ?? '').toLowerCase();
  const qLower = (file.quality_name ?? '').toLowerCase();
  const is4kFile =
    resLower.includes('2160') ||
    resLower.includes('4k') ||
    resLower.includes('uhd') ||
    qLower.includes('2160') ||
    (file.quality_rank ?? 0) >= 70;
  if (!is4kFile) return null;

  // 4K file -> 1080p-capped profile
  if (targetProfile.allows_2160p === false) {
    return targetProfile.can_auto_downgrade_from_4k ? null : '4k_to_1080p';
  }

  // 4K Remux file -> non-Remux 4K profile
  const isRemux4k = (file.quality_rank ?? 0) >= 100 || qLower.includes('remux');
  if (isRemux4k && targetProfile.allows_2160p === true && targetProfile.allows_remux === false) {
    return targetProfile.can_auto_downgrade_from_remux ? null : 'remux_to_4k';
  }

  return null;
}

export interface DiskHogItem {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  poster_path: string | null;
  composite_score: number | null;
  size_on_disk_bytes: number;
  estimated_savings_bytes: number;
  is_4k_file: boolean;
  downgrade_reason: string | null;
  recommended_action: 'keep_4k_encode' | 'downgrade_1080p' | 'keep_4k' | string;
  recommended_profile_id: string | null;
  recommended_profile_name: string | null;
  recommended_1080p_profile_id: string | null;
  recommended_1080p_profile_name: string | null;
  can_downgrade_profile: boolean;
  transfer?: TransferSummary | null;
  library: LibraryInfo;
}

export type SyncDriftKind = 'arr_missing_in_jellyfin' | 'jellyfin_untracked_in_arr';

export interface SyncDriftItem {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  poster_path: string | null;
  drift_kind: SyncDriftKind;
  library: LibraryInfo;
}

export interface LibraryEventRow {
  id: number;
  imdb_id: string;
  title: string;
  year: number | null;
  poster_path: string | null;
  event_type: 'quality_changed' | 'resolution_changed' | 'edition_changed' | string;
  old_value: string | null;
  new_value: string | null;
  detected_at: string;
}

export interface LibraryTransferAudit {
  total_owned_movies: number;
  total_disk_bytes: number;
  truly_missing_count: number;
  unreleased_monitored_count: number;
  library_movies_audited: number;
  botched_4k_count: number;
  no_official_4k_count: number;
  space_saver_count: number;
  wrong_profile_count: number;
  edition_mismatch_count: number;
  upgrade_worthy_count: number;
  below_hd_count: number;
  original_audio_missing_count: number;
  audio_or_hdr_note_count: number;
  sync_drift_arr_missing_jf_count: number;
  sync_drift_jf_untracked_arr_count: number;
  estimated_savings_bytes: number;
  available_profiles: QualityProfileOption[];
  items: AuditItem[];
  disk_hogs: DiskHogItem[];
  sync_drift_items: SyncDriftItem[];
  recent_events: LibraryEventRow[];
}

export interface BatchGrabInputItem {
  imdb_id: string;
  tmdb_id?: number | null;
  title?: string | null;
  year?: number | null;
}

export interface BatchGrabCandidate {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  composite_score: number | null;
  video_tier: VideoTier | null;
  recommended_edition?: string | null;
  unmapped_restrictive_tier?: boolean;
  effective_profile_id: string;
  effective_profile_name: string;
  profile_from_transfer_guide: boolean;
}

export interface BatchGrabResponse {
  dry_run: boolean;
  target: string;
  default_profile_id: string;
  default_profile_name: string;
  candidates: BatchGrabCandidate[];
  skipped_already_in_library: number;
  skipped_below_score: number;
  job_id?: string | null;
}

export type JellyfinSyncMode = 'two_way' | 'push_mirror' | 'pull_only';

export interface JellyfinCollectionSyncRow {
  id: number;
  source_kind: 'saved_view' | 'canon' | 'following' | 'jellyfin_native';
  source_key: string;
  collection_name: string;
  jellyfin_collection_id: string | null;
  sync_mode: JellyfinSyncMode;
  enabled: boolean;
  auto_sync: boolean;
  last_synced_at: string | null;
  last_item_count: number;
  last_error: string | null;
  pinned_jellyfin_ids?: string[];
  excluded_jellyfin_ids?: string[];
}

export interface JellyfinCollectionsListResponse {
  jellyfin_configured: boolean;
  items: JellyfinCollectionSyncRow[];
}

export interface JellyfinCollectionSyncResult {
  id: number;
  collection_name: string;
  sync_mode: JellyfinSyncMode;
  synced: boolean;
  jellyfin_configured: boolean;
  jellyfin_collection_id: string | null;
  item_count: number;
  added: number;
  removed: number;
  kept_from_jellyfin: number;
  respected_removals: number;
  message: string;
}

export interface RemoteJellyfinCollectionItem {
  id: string;
  name: string;
  child_count: number;
  already_linked: boolean;
}

export interface RemoteJellyfinCollectionsResponse {
  jellyfin_configured: boolean;
  items: RemoteJellyfinCollectionItem[];
}

export interface SearchMissingResponse {
  triggered: number;
  failed: number;
  message: string;
}

export interface PersonFilmographyItem {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  runtime_min: number | null;
  original_lang: string | null;
  genres: string[];
  poster_path: string | null;
  imdb_rating: number | null;
  composite_score: number | null;
  roles: string[];
  library: LibraryInfo;
  transfer?: TransferSummary | null;
}

export interface PersonDetailResponse {
  tmdb_person_id: number;
  name: string;
  profile_path: string | null;
  roles_summary: Record<string, number>;
  total_films: number;
  owned_count: number;
  watched_count: number;
  owned_pct: number;
  watched_pct: number;
  average_composite_score: number | null;
  filmography: PersonFilmographyItem[];
}

export interface FranchiseMovieItem {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  poster_path: string | null;
  composite_score: number | null;
  imdb_rating: number | null;
  owned: boolean;
  watched: boolean;
  library: LibraryInfo;
  transfer?: TransferSummary | null;
}

export interface IncompleteFranchise {
  collection_id: number;
  name: string;
  poster_path: string | null;
  total_released: number;
  owned_count: number;
  missing_count: number;
  watched_count: number;
  completion_pct: number;
  movies: FranchiseMovieItem[];
}

export interface ApplyProfileItem {
  imdb_id: string;
  arr_id: string;
  profile_id: string;
  profile_name?: string | null;
  target?: string | null;
  delete_existing_file?: boolean;
}

export interface ApplyProfileItemResult {
  imdb_id: string;
  arr_id: string;
  profile_id: string;
  profile_name: string | null;
  applied: boolean;
  file_deleted?: boolean;
  error: string | null;
}

export interface ApplyProfileResponse {
  dry_run: boolean;
  updated: number;
  failed: number;
  files_deleted: number;
  search_triggered: boolean;
  search_error?: string;
  results: ApplyProfileItemResult[];
}

export interface AnnotatedReleaseCandidate {
  guid: string;
  indexer_id: number;
  indexer: string;
  title: string;
  quality_name: string;
  resolution: string | null;
  quality_rank: number;
  size_bytes: number;
  protocol: string;
  seeders: number | null;
  leechers: number | null;
  age_days: number | null;
  custom_format_score: number;
  rejected: boolean;
  rejections: string[];
  info_url: string | null;
  detected_editions: string[];
  edition_match: 'recommended' | 'avoided' | 'neutral';
  tier_match: boolean;
}

export interface InteractiveReleasesResponse {
  arr_id: string;
  recommended_edition: string | null;
  video_tier: VideoTier | null;
  matching_count: number;
  total: number;
  releases: AnnotatedReleaseCandidate[];
}

export interface TransferSyncSummary {
  bundled_loaded: number;
  local_override_loaded: number;
  remote_loaded: number;
  total_in_db: number;
}

export interface MovieBrowseItem {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  original_title: string | null;
  year: number | null;
  runtime_min: number | null;
  original_lang: string | null;
  genres: string[];
  poster_path: string | null;
  overview?: string | null;
  tagline?: string | null;
  certification?: string | null;
  awards?: string | null;
  box_office?: string | null;
  imdb_rating: number | null;
  imdb_votes: number | null;
  tmdb_rating: number | null;
  tmdb_votes: number | null;
  rt_critic: number | null;
  rt_audience: number | null;
  metacritic: number | null;
  composite_score: number | null;
  gem_score: number | null;
  source_count: number;
  library: LibraryInfo;
  transfer?: TransferSummary | null;
}

export interface BrowseResponse {
  total: number;
  limit: number;
  offset: number;
  effective_weights: ScoringWeights;
  items: MovieBrowseItem[];
}

export interface MovieCreditView {
  tmdb_person_id: number;
  name: string;
  role: string;
  billing_order: number;
  profile_path: string | null;
}

export interface MovieKeywordView {
  keyword_id: number;
  keyword_name: string;
}

export interface MovieDetail {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  original_title: string | null;
  year: number | null;
  runtime_min: number | null;
  genres: string[];
  countries: string[];
  original_lang: string | null;
  poster_path: string | null;
  backdrop_path: string | null;
  overview: string | null;
  tagline?: string | null;
  certification?: string | null;
  awards?: string | null;
  box_office?: string | null;
  imdb_rating: number | null;
  imdb_votes: number | null;
  tmdb_rating: number | null;
  tmdb_votes: number | null;
  rt_critic: number | null;
  rt_audience: number | null;
  metacritic: number | null;
  composite_score: number | null;
  source_count: number;
  critic_mean: number | null;
  critic_stddev: number | null;
  critic_iqr: number | null;
  critic_count: number;
  tmdb_enriched_at: string | null;
  omdb_enriched_at: string | null;
  credits: MovieCreditView[];
  keywords: MovieKeywordView[];
  library: LibraryInfo;
  transfer?: TransferGuideEntry | null;
}

export interface ThreadWeights {
  director: number;
  cinematographer: number;
  composer: number;
  writer_cast: number;
  dna: number;
  critic_coendorsement: number;
}

export interface ThreadEdgeBadge {
  edge_type: string;
  label: string;
  weight: number;
}

export interface ThreadRecommendation {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  runtime_min: number | null;
  original_lang: string | null;
  genres: string[];
  poster_path: string | null;
  overview?: string | null;
  tagline?: string | null;
  certification?: string | null;
  awards?: string | null;
  box_office?: string | null;
  imdb_rating: number | null;
  imdb_votes: number | null;
  tmdb_rating: number | null;
  metacritic: number | null;
  rt_critic: number | null;
  composite_score: number | null;
  source_count: number;
  thread_score: number;
  edges: ThreadEdgeBadge[];
  library: LibraryInfo;
  transfer?: TransferSummary | null;
}

export interface ThreadResponse {
  seed: MovieDetail;
  weights: ThreadWeights;
  bridge_mode: boolean;
  recommendations: ThreadRecommendation[];
}

export interface MatchedCritic {
  critic_id: string;
  name: string;
  publication: string | null;
  scored_count: number;
  mean_score: number;
  stddev_score: number;
  overlap: number;
  raw_pearson: number;
  weight: number;
  muted: boolean;
}

export type CalibrationPool = 'auto' | 'watched' | 'library' | 'all';

export interface CalibrationPick {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  runtime_min: number | null;
  original_lang: string | null;
  genres: string[];
  director: string | null;
  poster_path: string | null;
  overview: string | null;
  imdb_rating: number | null;
  critic_mean: number;
  critic_stddev: number;
  critic_iqr: number;
  critic_count: number;
  polarization: number;
  pool_tier: string;
  info_gain: number;
  watched: boolean;
  in_library: boolean;
}

export interface CalibrationPoolCounts {
  watched: number;
  library: number;
  all: number;
}

export interface UnseenOutlierItem {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  runtime_min: number | null;
  original_lang: string | null;
  genres: string[];
  poster_path: string | null;
  overview?: string | null;
  tagline?: string | null;
  certification?: string | null;
  awards?: string | null;
  box_office?: string | null;
  imdb_rating: number | null;
  critic_count: number;
  polarization: number;
  library: LibraryInfo;
}

export interface CalibrationNextResponse {
  pick: CalibrationPick | null;
  rated_count: number;
  skipped_count: number;
  critic_count: number;
  pool_counts: CalibrationPoolCounts;
  unseen_outliers: UnseenOutlierItem[];
}

export interface RegistryCriticEntry {
  critic_id: string;
  name: string;
  publication: string | null;
  feed_url: string;
  kind: string;
  enabled: boolean;
  scored_count: number;
}

export interface CriticsRegistryResponse {
  builtin: RegistryCriticEntry[];
  total_critics_in_db: number;
}

export interface MatchedCriticsResponse {
  user_mean: number;
  user_stddev: number;
  rated_count: number;
  critics: MatchedCritic[];
  anti_critics: MatchedCritic[];
  ratings: Array<{
    imdb_id: string;
    title: string | null;
    year: number | null;
    score_0_100: number | null;
    skipped: boolean;
    source: string;
    rated_at: string;
  }>;
}

export interface OutlierMovieRow {
  imdb_id: string;
  title: string;
  year: number | null;
  genres: string[];
  poster_path: string | null;
  overview?: string | null;
  tagline?: string | null;
  certification?: string | null;
  awards?: string | null;
  box_office?: string | null;
  imdb_rating: number | null;
  critic_mean: number;
  critic_stddev: number;
  critic_iqr: number;
  critic_count: number;
  polarization: number;
  watched: boolean;
  in_library: boolean;
}

export interface CriticEndorsement {
  critic_id: string;
  critic_name: string;
  publication: string | null;
  weight: number;
  score_0_100: number;
  original_grade: string | null;
  review_url: string | null;
}

export interface FollowingItem {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  genres: string[];
  poster_path: string | null;
  overview?: string | null;
  tagline?: string | null;
  certification?: string | null;
  awards?: string | null;
  box_office?: string | null;
  imdb_rating: number | null;
  predicted_score: number;
  matched_critic_count: number;
  endorsements: CriticEndorsement[];
  cult_classic_alert: boolean;
  anti_critic_pans: CriticEndorsement[];
  library: LibraryInfo;
  transfer?: TransferSummary | null;
}

export interface GenomeFeature {
  feature_key: string;
  feature_type: string;
  label: string;
  user_count: number;
  corpus_count: number;
  base_tfidf: number;
  multiplier: number;
  muted: boolean;
  effective_weight: number;
}

export interface GenomeDiscoveryItem {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  runtime_min: number | null;
  original_lang: string | null;
  genres: string[];
  poster_path: string | null;
  overview?: string | null;
  tagline?: string | null;
  certification?: string | null;
  awards?: string | null;
  box_office?: string | null;
  imdb_rating: number | null;
  imdb_votes: number | null;
  composite_score: number;
  genome_fit: number;
  gem_score: number;
  matched_features: string[];
  library: LibraryInfo;
}

export interface FilmographyGap {
  person_id: number;
  person_name: string;
  role: string;
  watched_count: number;
  total_catalog_count: number;
  completion_pct: number;
  missing_imdb_id: string;
  missing_tmdb_id: number | null;
  missing_title: string;
  missing_year: number | null;
  missing_score: number | null;
  missing_in_library: boolean;
}

export interface BlindspotItem {
  category: string;
  bucket: string;
  watched_in_bucket: number;
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  composite_score: number | null;
  genome_fit: number;
  reason: string;
}

export interface TasteGenomeReport {
  positive_library_count: number;
  corpus_count: number;
  serendipity_alpha: number;
  top_features: GenomeFeature[];
  recommendations: GenomeDiscoveryItem[];
  filmography_gaps: FilmographyGap[];
  blindspots: BlindspotItem[];
}

export interface TonightPick {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  runtime_min: number | null;
  original_lang: string | null;
  genres: string[];
  poster_path: string | null;
  overview: string | null;
  composite_score: number | null;
  predicted_score: number | null;
  tonight_score: number;
  receipt: string;
  reasons: string[];
  library: LibraryInfo;
  transfer?: TransferSummary | null;
}

export interface TonightResponse {
  scope: 'library_unwatched' | 'discover';
  tone: 'any' | 'tense_bleak' | 'hypnotic_vibes' | 'kinetic_fun';
  max_runtime_min: number | null;
  serendipity: number;
  total_candidates: number;
  picks: TonightPick[];
}

export interface CanonPackSummary {
  id: string;
  name: string;
  category: string;
  description: string;
  total_entries: number;
  owned_count: number;
  watched_count: number;
  owned_pct: number;
  watched_pct: number;
}

export interface CanonEntryStatus {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  year: number | null;
  note: string | null;
  composite_score: number | null;
  imdb_rating: number | null;
  poster_path: string | null;
  in_catalog: boolean;
  library: LibraryInfo;
  transfer?: TransferSummary | null;
}

export interface CanonPackDetail {
  summary: CanonPackSummary;
  entries: CanonEntryStatus[];
}

export interface FollowingResponse {
  matched_critics_count: number;
  items: FollowingItem[];
}

export interface AutoPullRuleSpec {
  min_predicted_score: number;
  min_matched_critics: number;
  min_critic_score: number;
  min_year: number | null;
  genres: string[];
  only_not_in_library: boolean;
  max_grabs_per_run: number;
}

export interface AutoPullRuleRow {
  id: number;
  name: string;
  enabled: boolean;
  rule: AutoPullRuleSpec;
  last_run_at: string | null;
}

export interface AutoPullRunResult {
  dry_run: boolean;
  matched_candidates: Array<{
    rule_name: string;
    imdb_id: string;
    title: string;
    year: number | null;
    predicted_score: number;
    grabbed: boolean;
  }>;
  grabbed: number;
  errors: string[];
}

export interface CriticImportSummary {
  critics_upserted: number;
  reviews_upserted: number;
  reviews_skipped_unknown_movie: number;
  movies_stats_updated: number;
}

export interface DbStats {
  total_movies: number;
  in_arr: number;
  has_file: number;
  missing_not_downloading: number;
  downloading: number;
  in_jellyfin: number;
  watched: number;
  last_imdb_sync: string | null;
  last_library_sync: string | null;
}

export interface RadarrPublicStatus {
  enabled: boolean;
  configured: boolean;
  url: string;
  quality_profile_id: number;
  root_folder_path: string;
}

export interface ScryerPublicStatus {
  enabled: boolean;
  configured: boolean;
  url: string;
  quality_profile_id: string;
  root_folder_path: string;
}

export interface JellyfinPublicStatus {
  enabled: boolean;
  configured: boolean;
  url: string;
  public_url: string;
  user_id_configured: boolean;
}

export interface PlexPublicStatus {
  enabled: boolean;
  configured: boolean;
  url: string;
  public_url: string;
  section_ids: string[];
}

export interface EmbyPublicStatus {
  enabled: boolean;
  configured: boolean;
  url: string;
  public_url: string;
  user_id_configured: boolean;
}

export interface PublicStatusConfig {
  imdb_min_votes: number;
  scoring: {
    imdb_prior_votes: number;
    tmdb_prior_votes: number;
    global_mean: number;
    weight_imdb: number;
    weight_tmdb: number;
    weight_metacritic: number;
    weight_rt_critic: number;
    weight_rt_audience: number;
  };
  radarr: RadarrPublicStatus;
  scryer: ScryerPublicStatus;
  jellyfin: JellyfinPublicStatus;
  plex: PlexPublicStatus;
  emby: EmbyPublicStatus;
  tmdb_configured: boolean;
  tmdb_paid?: boolean;
  omdb_configured: boolean;
  omdb_paid?: boolean;
  transfers?: TransfersPublicConfig;
}

export interface SetupStatusResponse {
  onboarding_completed: boolean;
  catalog_empty: boolean;
  total_movies: number;
  has_any_connector: boolean;
  has_enrichment_key: boolean;
  config_writable: boolean;
  config: PublicStatusConfig;
}

export interface SetupConfigPatch {
  imdb_min_votes?: number;
  tmdb_api_key?: string;
  clear_tmdb_api_key?: boolean;
  tmdb_paid?: boolean;
  omdb_api_key?: string;
  clear_omdb_api_key?: boolean;
  omdb_paid?: boolean;
  radarr?: {
    enabled?: boolean;
    url?: string;
    api_key?: string;
    clear_api_key?: boolean;
    quality_profile_id?: number;
    root_folder_path?: string;
  };
  scryer?: {
    enabled?: boolean;
    url?: string;
    api_key?: string;
    clear_api_key?: boolean;
    quality_profile_id?: string;
    root_folder_path?: string;
  };
  jellyfin?: {
    enabled?: boolean;
    url?: string;
    api_key?: string;
    clear_api_key?: boolean;
    user_id?: string;
    public_url?: string;
  };
  plex?: {
    enabled?: boolean;
    url?: string;
    token?: string;
    clear_token?: boolean;
    public_url?: string;
    section_ids?: string[];
  };
  emby?: {
    enabled?: boolean;
    url?: string;
    api_key?: string;
    clear_api_key?: boolean;
    user_id?: string;
    public_url?: string;
  };
  transfers?: {
    remote_url?: string;
    profile_mappings?: TransferProfileMappings;
  };
}

export interface SetupSaveResponse {
  saved: boolean;
  persisted_to_disk: boolean;
  config: PublicStatusConfig;
}

export interface JobEvent {
  seq?: number;
  job_id: string;
  kind: string;
  status: 'queued' | 'running' | 'completed' | 'failed';
  phase: string;
  message: string;
  processed: number;
  total: number | null;
  percent: number | null;
  timestamp: string;
}

export interface JobStartedResponse {
  job_id: string;
  kind?: string;
  queued?: boolean;
  queue_position?: number;
}

export interface StatusResponse {
  stats: DbStats;
  config: PublicStatusConfig;
  recent_jobs: JobEvent[];
  active_queues?: Record<string, number>;
  enrichment?: {
    omdb_daily_used: number;
    omdb_daily_limit: number;
    last_critics_sync_at: string | null;
    library_tmdb_enriched: number;
    library_omdb_enriched?: number;
    library_total: number;
  };
}

export interface ConnectorHealth {
  source: string;
  ok: boolean;
  version: string | null;
  message: string;
}

export interface BrowseQueryParams {
  q?: string;
  genre?: string;
  year_min?: number | null;
  year_max?: number | null;
  min_votes?: number | null;
  max_votes?: number | null;
  runtime_min?: number | null;
  runtime_max?: number | null;
  min_score?: number | null;
  min_metacritic?: number | null;
  min_critic_stddev?: number | null;
  min_audience_score?: number | null;
  min_audience_minus_critic?: number | null;
  max_polarization?: boolean;
  not_in_library?: boolean;
  in_library?: boolean;
  missing_not_downloading?: boolean;
  downloading?: boolean;
  unwatched?: boolean;
  watched?: boolean;
  balance?: number | null;
  serendipity?: number | null;
  w_imdb?: number | null;
  w_tmdb?: number | null;
  w_mc?: number | null;
  w_rt_c?: number | null;
  w_rt_a?: number | null;
  sort?: string;
  limit?: number;
  offset?: number;
}

export interface BuiltInSmartView {
  slug: string;
  name: string;
  description: string;
  filter: Partial<BrowseQueryParams>;
}

export interface SavedViewRow {
  id: number;
  name: string;
  description: string | null;
  filter: Partial<BrowseQueryParams>;
  created_at: string;
}

export interface ViewsResponse {
  built_in: BuiltInSmartView[];
  saved: SavedViewRow[];
}

const TMDB_IMAGE_PATH_RE = /^\/[A-Za-z0-9_.-]+\.(jpg|jpeg|png|webp)$/i;
const IMDB_ID_RE = /^tt\d{6,10}$/;

export function tmdbPosterUrl(path: string | null, size: 'w185' | 'w342' | 'w500' = 'w185'): string | null {
  if (!path || !TMDB_IMAGE_PATH_RE.test(path)) return null;
  return `https://image.tmdb.org/t/p/${size}${path}`;
}

export function tmdbBackdropUrl(path: string | null, size: 'w780' | 'w1280' = 'w780'): string | null {
  if (!path || !TMDB_IMAGE_PATH_RE.test(path)) return null;
  return `https://image.tmdb.org/t/p/${size}${path}`;
}

/**
 * Returns the best poster URL: TMDB poster if enriched, otherwise Metahub's free IMDb poster CDN
 * so every film shows real artwork immediately without waiting for batch API enrichment.
 */
export function resolvePosterUrl(
  posterPath: string | null | undefined,
  imdbId: string | null | undefined,
  size: 'w185' | 'w342' | 'w500' = 'w342',
): string | null {
  const tmdb = tmdbPosterUrl(posterPath ?? null, size);
  if (tmdb) return tmdb;
  const cleanId = imdbId?.trim().toLowerCase();
  if (!cleanId || !IMDB_ID_RE.test(cleanId)) return null;
  return `https://images.metahub.space/poster/medium/${cleanId}/img`;
}

export function safeHttpUrl(raw: string | null | undefined): string | null {
  if (!raw) return null;
  try {
    const parsed = new URL(raw);
    if (parsed.protocol === 'http:' || parsed.protocol === 'https:') {
      return parsed.toString();
    }
    return null;
  } catch {
    return null;
  }
}

export function imdbTitleUrl(imdbId: string): string | null {
  const trimmed = imdbId.trim().toLowerCase();
  if (!IMDB_ID_RE.test(trimmed)) return null;
  return `https://www.imdb.com/title/${trimmed}/`;
}

export function parseFiniteNumber(val: unknown): number | null {
  if (val === '' || val === null || val === undefined) return null;
  const n = typeof val === 'number' ? val : Number(val);
  return Number.isFinite(n) ? n : null;
}

export function isAbortError(err: unknown): boolean {
  return err instanceof DOMException && err.name === 'AbortError';
}

export function formatRuntime(minutes: number | null | undefined): string | null {
  if (!minutes || minutes <= 0) return null;
  const h = Math.floor(minutes / 60);
  const m = minutes % 60;
  if (h === 0) return `${m}m`;
  return m === 0 ? `${h}h` : `${h}h ${m}m`;
}

export function formatDiscoveryDepth(alpha: number): string {
  if (alpha <= 0.01) return 'Off';
  if (alpha < 0.35) return 'Subtle';
  if (alpha < 0.7) return 'Balanced';
  return 'Deep Cuts';
}

/** Formats large vote counts compactly (e.g. 2_300_000 -> "2.3M"). */
export function formatVotes(votes: number | null | undefined): string {
  if (!votes || votes <= 0) return '';
  if (votes >= 1_000_000) return `${(votes / 1_000_000).toFixed(1)}M`;
  if (votes >= 1_000) return `${Math.round(votes / 1_000)}k`;
  return String(votes);
}

/** Normalizes any 0–100 score to an integer string (e.g. 94 -> "94"). */
export function formatScore100(score: number | null | undefined): string {
  if (score === null || score === undefined || !Number.isFinite(score)) return '—';
  return String(Math.round(Math.max(0, Math.min(100, score))));
}

/** Converts a 0–10 rating (IMDb / TMDB) onto the unified 0–100 scale (e.g. 9.2 -> "92"). */
export function formatTenTo100(rating: number | null | undefined): string {
  if (rating === null || rating === undefined || !Number.isFinite(rating)) return '—';
  return String(Math.round(Math.max(0, Math.min(10, rating)) * 10));
}

/** Computes "Finishes at HH:mm" (24h local time) given a film's runtime in minutes. */
export function formatFinishTime(runtimeMin: number | null | undefined, nowMs = Date.now()): string | null {
  if (!runtimeMin || runtimeMin <= 0 || !Number.isFinite(runtimeMin)) return null;
  const end = new Date(nowMs + runtimeMin * 60_000);
  const hh = String(end.getHours()).padStart(2, '0');
  const mm = String(end.getMinutes()).padStart(2, '0');
  return `Finishes at ${hh}:${mm}`;
}

export function loadStorage<T>(key: string, fallback: T): T {
  try {
    const raw = window.localStorage.getItem(key);
    if (raw === null) return fallback;
    const parsed: unknown = JSON.parse(raw);
    if (parsed === null || parsed === undefined) return fallback;
    if (typeof fallback === 'object' && fallback !== null && !Array.isArray(fallback)) {
      if (typeof parsed !== 'object' || Array.isArray(parsed)) return fallback;
    } else if (Array.isArray(fallback)) {
      if (!Array.isArray(parsed)) return fallback;
    } else if (fallback !== null && fallback !== undefined && typeof parsed !== typeof fallback) {
      return fallback;
    }
    return parsed as T;
  } catch {
    return fallback;
  }
}

export function saveStorage(key: string, value: unknown): void {
  try {
    if (value === null || value === undefined) {
      window.localStorage.removeItem(key);
    } else {
      window.localStorage.setItem(key, JSON.stringify(value));
    }
  } catch {
    // ignore quota / private-browsing storage errors
  }
}

export function formatLibraryStatus(lib: LibraryInfo): {
  label: string;
  shortLabel: string;
  dotCls: string;
  textCls: string;
  cls: string;
} {
  if (lib.is_downloading) {
    return {
      label: 'Downloading',
      shortLabel: 'Downloading',
      dotCls: 'bg-sky-400',
      textCls: 'text-sky-300',
      cls: 'bg-sky-500/10 text-sky-300 border-sky-500/30',
    };
  }
  if (lib.has_file) {
    return {
      label: lib.resolution ? `In Library · ${lib.resolution}` : 'In Library',
      shortLabel: lib.resolution || 'On Disk',
      dotCls: 'bg-emerald-400',
      textCls: 'text-emerald-300',
      cls: 'bg-emerald-500/10 text-emerald-300 border-emerald-500/30',
    };
  }
  if (lib.in_arr) {
    return {
      label: 'Missing',
      shortLabel: 'Missing',
      dotCls: 'bg-rose-400',
      textCls: 'text-rose-300',
      cls: 'bg-rose-500/10 text-rose-300 border-rose-500/30',
    };
  }
  if (lib.jellyfin_id) {
    const serverName =
      lib.media_source === 'plex'
        ? 'Plex'
        : lib.media_source === 'emby'
          ? 'Emby'
          : 'Jellyfin';
    return {
      label: `In ${serverName}`,
      shortLabel: serverName,
      dotCls: 'bg-emerald-400',
      textCls: 'text-emerald-300',
      cls: 'bg-emerald-500/10 text-emerald-300 border-emerald-500/30',
    };
  }
  return {
    label: 'Not in Library',
    shortLabel: '',
    dotCls: 'bg-zinc-600',
    textCls: 'text-zinc-500',
    cls: 'bg-zinc-900 text-zinc-500 border-zinc-800',
  };
}

async function fetchJson<T>(url: string, init?: RequestInit): Promise<T> {
  const res = await fetch(url, init);
  if (!res.ok) {
    let msg = `HTTP ${res.status}`;
    try {
      const err = (await res.json()) as { error?: string };
      if (err.error) msg = err.error;
    } catch {
      // ignore parse failure
    }
    throw new Error(msg);
  }
  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

export async function fetchStatus(): Promise<StatusResponse> {
  return fetchJson<StatusResponse>('/api/v1/status');
}

export async function fetchSetupStatus(): Promise<SetupStatusResponse> {
  return fetchJson<SetupStatusResponse>('/api/v1/setup/status');
}

export async function saveSetupConfig(patch: SetupConfigPatch): Promise<SetupSaveResponse> {
  return fetchJson<SetupSaveResponse>('/api/v1/setup/config', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(patch),
  });
}

export async function completeSetup(completed = true): Promise<{ onboarding_completed: boolean }> {
  return fetchJson<{ onboarding_completed: boolean }>('/api/v1/setup/complete', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ completed }),
  });
}

export async function fetchGenres(): Promise<string[]> {
  const res = await fetchJson<{ genres: string[] }>('/api/v1/genres');
  return res.genres;
}

export async function fetchViews(): Promise<ViewsResponse> {
  return fetchJson<ViewsResponse>('/api/v1/views');
}

export async function createSavedView(payload: {
  name: string;
  description?: string;
  filter: Partial<BrowseQueryParams>;
}): Promise<SavedViewRow> {
  return fetchJson<SavedViewRow>('/api/v1/views', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  });
}

export async function deleteSavedView(id: number): Promise<void> {
  await fetchJson<void>(`/api/v1/views/${id}`, { method: 'DELETE' });
}

export async function browseMovies(
  params: BrowseQueryParams,
  signal?: AbortSignal,
): Promise<BrowseResponse> {
  const qs = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value === undefined || value === null || value === '' || value === false) continue;
    qs.set(key, String(value));
  }
  return fetchJson<BrowseResponse>(`/api/v1/movies?${qs.toString()}`, { signal });
}

export async function fetchThread(
  imdbId: string,
  params: {
    w_director?: number;
    w_cinematographer?: number;
    w_composer?: number;
    w_writer_cast?: number;
    w_dna?: number;
    w_critic?: number;
    hide_owned?: boolean;
    only_unwatched?: boolean;
    bridge_mode?: boolean;
    limit?: number;
    enrich_seed?: boolean;
  } = {},
  signal?: AbortSignal,
): Promise<ThreadResponse> {
  const qs = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value === undefined || value === null || value === false) continue;
    qs.set(key, String(value));
  }
  const suffix = qs.toString() ? `?${qs.toString()}` : '';
  return fetchJson<ThreadResponse>(`/api/v1/thread/${encodeURIComponent(imdbId)}${suffix}`, { signal });
}

export async function grabMovie(payload: {
  imdb_id: string;
  tmdb_id?: number | null;
  title: string;
  year?: number | null;
  search_now?: boolean;
  quality_profile_override?: string | null;
}): Promise<{
  source: string;
  arr_id: string;
  title: string;
  monitored: boolean;
  quality_profile_id?: string | null;
  quality_profile_name?: string | null;
  profile_from_transfer_guide?: boolean;
  recommended_edition?: string | null;
}> {
  return fetchJson('/api/v1/actions/grab', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      ...payload,
      search_now: payload.search_now ?? true,
    }),
  });
}

export async function triggerImdbSync(minVotes?: number): Promise<JobStartedResponse> {
  return fetchJson('/api/v1/sync/imdb', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(minVotes !== undefined ? { min_votes: minVotes } : {}),
  });
}

export async function triggerLibrarySync(
  target: 'all' | 'radarr' | 'scryer' | 'jellyfin' | 'plex' | 'emby' = 'all',
): Promise<JobStartedResponse> {
  return fetchJson('/api/v1/sync/library', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ target }),
  });
}

export async function fetchMovieDetail(
  imdbId: string,
  enrich = true,
  signal?: AbortSignal,
): Promise<MovieDetail> {
  const qs = enrich ? '?enrich=true' : '';
  return fetchJson<MovieDetail>(`/api/v1/movies/${encodeURIComponent(imdbId)}${qs}`, { signal });
}

export async function triggerEnrichSync(opts: {
  source?: 'all' | 'tmdb' | 'omdb';
  scope?: 'catalog' | 'library';
  imdb_id?: string;
  limit?: number;
} = {}): Promise<JobStartedResponse> {
  return fetchJson('/api/v1/sync/enrich', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(opts),
  });
}

export async function triggerCriticsSync(): Promise<JobStartedResponse> {
  return fetchJson('/api/v1/sync/critics', {
    method: 'POST',
  });
}

export async function testConnectors(): Promise<ConnectorHealth[]> {
  return fetchJson<ConnectorHealth[]>('/api/v1/connectors/test', {
    method: 'POST',
  });
}

export interface RadarrQualityProfileInfo {
  id: number;
  name: string;
  upgrade_allowed?: boolean;
  allows_2160p?: boolean;
  allows_1080p?: boolean;
  allows_remux?: boolean;
  max_resolution?: number;
  cutoff_name?: string | null;
  can_auto_downgrade_from_4k?: boolean;
  can_auto_downgrade_from_remux?: boolean;
  summary?: string;
}

export interface RadarrOptionsResponse {
  quality_profiles: RadarrQualityProfileInfo[];
  root_folders: Array<{ id: number; path: string }>;
}

export async function fetchRadarrOptions(): Promise<RadarrOptionsResponse> {
  return fetchJson<RadarrOptionsResponse>('/api/v1/connectors/radarr/options');
}

export async function fetchCalibrationNext(
  pool: CalibrationPool = 'auto',
  signal?: AbortSignal,
): Promise<CalibrationNextResponse> {
  const qs = pool === 'auto' ? '' : `?pool=${encodeURIComponent(pool)}`;
  return fetchJson<CalibrationNextResponse>(`/api/v1/calibrate/next${qs}`, { signal });
}

export async function submitCalibrationRating(
  imdbId: string,
  score0To100: number,
  pool: CalibrationPool = 'auto',
): Promise<{
  saved: boolean;
  rated_count: number;
  top_critics: MatchedCritic[];
  next_pick: CalibrationPick | null;
  pool_counts: CalibrationPoolCounts;
}> {
  return fetchJson('/api/v1/calibrate/rate', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      imdb_id: imdbId,
      score_0_100: score0To100,
      source: 'quiz',
      pool,
    }),
  });
}

export async function skipCalibrationMovie(
  imdbId: string,
  pool: CalibrationPool = 'auto',
): Promise<{ skipped: boolean; next_pick: CalibrationPick | null; pool_counts: CalibrationPoolCounts }> {
  return fetchJson('/api/v1/calibrate/skip', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ imdb_id: imdbId, pool }),
  });
}

export async function toggleCriticMuted(
  criticId: string,
  muted: boolean,
): Promise<{ ok: boolean; muted: boolean }> {
  return fetchJson(`/api/v1/calibrate/critics/${encodeURIComponent(criticId)}/mute`, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ muted }),
  });
}

export async function importJellyfinFavorites(): Promise<{ imported: number }> {
  return fetchJson('/api/v1/calibrate/import-jellyfin', {
    method: 'POST',
  });
}

export async function importLetterboxdUser(username: string): Promise<{ imported: number }> {
  return fetchJson('/api/v1/calibrate/import-letterboxd', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ username }),
  });
}

export async function fetchCriticsRegistry(): Promise<CriticsRegistryResponse> {
  return fetchJson<CriticsRegistryResponse>('/api/v1/critics/registry');
}

export async function toggleRegistryCritic(
  criticId: string,
  enabled: boolean,
): Promise<{ ok: boolean; enabled: boolean }> {
  return fetchJson('/api/v1/critics/registry/toggle', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ critic_id: criticId, enabled }),
  });
}

export async function fetchMatchedCritics(): Promise<MatchedCriticsResponse> {
  return fetchJson<MatchedCriticsResponse>('/api/v1/calibrate/critics');
}

export async function fetchOutliers(limit = 30): Promise<OutlierMovieRow[]> {
  const res = await fetchJson<{ items: OutlierMovieRow[] }>(`/api/v1/calibrate/outliers?limit=${limit}`);
  return res.items;
}

export async function importCriticCorpus(payload: {
  content?: string;
  rss_url?: string;
  critic_id?: string;
  critic_name?: string;
  publication?: string;
}): Promise<CriticImportSummary> {
  return fetchJson<CriticImportSummary>('/api/v1/critics/import', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  });
}

export async function fetchFollowingFeed(
  params: {
    min_critic_score?: number;
    not_in_library?: boolean;
    unwatched?: boolean;
    limit?: number;
  } = {},
  signal?: AbortSignal,
): Promise<FollowingResponse> {
  const qs = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v === undefined || v === null || v === false) continue;
    qs.set(k, String(v));
  }
  return fetchJson<FollowingResponse>(`/api/v1/following?${qs.toString()}`, { signal });
}

export async function fetchAutoPullRules(): Promise<AutoPullRuleRow[]> {
  return fetchJson<AutoPullRuleRow[]>('/api/v1/autopull/rules');
}

export async function createAutoPullRule(payload: {
  name: string;
  enabled: boolean;
  rule: AutoPullRuleSpec;
}): Promise<AutoPullRuleRow> {
  return fetchJson<AutoPullRuleRow>('/api/v1/autopull/rules', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  });
}

export async function deleteAutoPullRule(id: number): Promise<void> {
  await fetchJson<void>(`/api/v1/autopull/rules/${id}`, { method: 'DELETE' });
}

export async function runAutoPull(dryRun = true): Promise<AutoPullRunResult> {
  return fetchJson<AutoPullRunResult>('/api/v1/autopull/run', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ dry_run: dryRun }),
  });
}

export async function fetchTasteGenome(
  serendipity = 0.35,
  limit = 24,
  signal?: AbortSignal,
): Promise<TasteGenomeReport> {
  return fetchJson<TasteGenomeReport>(
    `/api/v1/genome?serendipity=${encodeURIComponent(String(serendipity))}&limit=${limit}`,
    { signal },
  );
}

export async function saveGenomeOverride(payload: {
  feature_key: string;
  feature_type: string;
  label: string;
  multiplier: number;
  muted: boolean;
}): Promise<void> {
  await fetchJson('/api/v1/genome/overrides', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  });
}

export async function resetGenomeOverride(featureKey: string): Promise<void> {
  await fetchJson(`/api/v1/genome/overrides/${encodeURIComponent(featureKey)}`, {
    method: 'DELETE',
  });
}

export async function fetchTonightPicks(
  params: {
    scope?: 'library_unwatched' | 'discover';
    max_runtime_min?: number | null;
    tone?: 'any' | 'tense_bleak' | 'hypnotic_vibes' | 'kinetic_fun';
    serendipity?: number;
    offset?: number;
  } = {},
  signal?: AbortSignal,
): Promise<TonightResponse> {
  const qs = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v === undefined || v === null) continue;
    qs.set(k, String(v));
  }
  return fetchJson<TonightResponse>(`/api/v1/tonight?${qs.toString()}`, { signal });
}

export async function fetchCanons(): Promise<CanonPackSummary[]> {
  return fetchJson<CanonPackSummary[]>('/api/v1/canons');
}

export async function fetchCanonDetail(packId: string, signal?: AbortSignal): Promise<CanonPackDetail> {
  return fetchJson<CanonPackDetail>(`/api/v1/canons/${encodeURIComponent(packId)}`, { signal });
}

export interface TransferBrowseParams {
  video_tier?: VideoTier | '';
  hdr_verdict?: HdrVerdict | '';
  audio_verdict?: AudioVerdict | '';
  aspect_ratio_verdict?: AspectRatioVerdict | '';
  three_d_verdict?: ThreeDVerdict | '';
  has_edition_trap?: boolean;
  in_library?: boolean;
  search?: string;
}

export async function fetchTransfers(
  params: TransferBrowseParams = {},
  signal?: AbortSignal,
): Promise<TransferBrowseItem[]> {
  const qs = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v === undefined || v === null || v === false || v === '') continue;
    qs.set(k, String(v));
  }
  const suffix = qs.toString();
  return fetchJson<TransferBrowseItem[]>(`/api/v1/transfers${suffix ? `?${suffix}` : ''}`, { signal });
}

export async function fetchTransferByImdb(
  imdbId: string,
  signal?: AbortSignal,
): Promise<TransferGuideEntry> {
  return fetchJson<TransferGuideEntry>(`/api/v1/transfers/${encodeURIComponent(imdbId)}`, { signal });
}

export async function fetchTransferAudit(signal?: AbortSignal): Promise<LibraryTransferAudit> {
  return fetchJson<LibraryTransferAudit>('/api/v1/transfers/audit', { signal });
}

export async function syncTransfers(remoteUrl?: string): Promise<TransferSyncSummary> {
  return fetchJson<TransferSyncSummary>('/api/v1/transfers/sync', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(remoteUrl ? { remote_url: remoteUrl } : {}),
  });
}

export async function applyQualityProfile(
  items: ApplyProfileItem[],
  confirm: boolean,
  triggerSearch = false,
): Promise<ApplyProfileResponse> {
  return fetchJson<ApplyProfileResponse>('/api/v1/actions/apply-profile', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({
      items,
      confirm,
      trigger_search: triggerSearch,
    }),
  });
}

export async function fetchInteractiveReleases(
  arrId: string,
  imdbId?: string | null,
  target?: string | null,
  signal?: AbortSignal,
): Promise<InteractiveReleasesResponse> {
  const qs = new URLSearchParams({ arr_id: arrId });
  if (imdbId) qs.set('imdb_id', imdbId);
  if (target) qs.set('target', target);
  return fetchJson<InteractiveReleasesResponse>(`/api/v1/actions/releases?${qs.toString()}`, { signal });
}

export async function grabInteractiveRelease(payload: {
  guid: string;
  indexer_id: number;
  target?: string | null;
}): Promise<{ grabbed: boolean; message: string }> {
  return fetchJson('/api/v1/actions/grab-release', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  });
}

export async function grabBatch(
  payload: {
    items: BatchGrabInputItem[];
    min_score?: number | null;
    target?: string;
    search_now?: boolean;
    confirm: boolean;
  },
  signal?: AbortSignal,
): Promise<BatchGrabResponse> {
  return fetchJson<BatchGrabResponse>('/api/v1/actions/grab-batch', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
    signal,
  });
}

export async function fetchPersonDetail(
  tmdbPersonId: number,
  signal?: AbortSignal,
): Promise<PersonDetailResponse> {
  return fetchJson<PersonDetailResponse>(`/api/v1/people/${encodeURIComponent(String(tmdbPersonId))}`, {
    signal,
  });
}

export async function fetchIncompleteFranchises(
  signal?: AbortSignal,
): Promise<IncompleteFranchise[]> {
  return fetchJson<IncompleteFranchise[]>('/api/v1/franchises/incomplete', { signal });
}

export async function fetchJellyfinCollections(
  signal?: AbortSignal,
): Promise<JellyfinCollectionsListResponse> {
  return fetchJson<JellyfinCollectionsListResponse>('/api/v1/collections/jellyfin', { signal });
}

export async function upsertJellyfinCollection(payload: {
  source_kind: 'saved_view' | 'canon' | 'following' | 'jellyfin_native';
  source_key: string;
  collection_name: string;
  jellyfin_collection_id?: string | null;
  sync_mode?: JellyfinSyncMode;
  enabled?: boolean;
  auto_sync?: boolean;
}): Promise<JellyfinCollectionSyncRow> {
  return fetchJson<JellyfinCollectionSyncRow>('/api/v1/collections/jellyfin', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  });
}

export async function fetchRemoteJellyfinCollections(
  signal?: AbortSignal,
): Promise<RemoteJellyfinCollectionsResponse> {
  return fetchJson<RemoteJellyfinCollectionsResponse>('/api/v1/collections/jellyfin/remote', {
    signal,
  });
}

export async function importRemoteJellyfinCollection(payload: {
  jellyfin_collection_id: string;
  collection_name: string;
  sync_mode?: 'two_way' | 'pull_only';
  auto_sync?: boolean;
}): Promise<JellyfinCollectionSyncResult> {
  return fetchJson<JellyfinCollectionSyncResult>('/api/v1/collections/jellyfin/import', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  });
}

export async function searchMissingMovies(
  items: Array<{ imdb_id: string; arr_id: string; target?: string | null }>,
): Promise<SearchMissingResponse> {
  return fetchJson<SearchMissingResponse>('/api/v1/actions/search-missing', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ items }),
  });
}

export async function deleteJellyfinCollection(id: number): Promise<void> {
  await fetchJson(`/api/v1/collections/jellyfin/${id}`, { method: 'DELETE' });
}

export async function syncJellyfinCollection(id: number): Promise<JellyfinCollectionSyncResult> {
  return fetchJson<JellyfinCollectionSyncResult>(`/api/v1/collections/jellyfin/${id}/sync`, {
    method: 'POST',
  });
}

export async function syncAllJellyfinCollections(): Promise<JellyfinCollectionSyncResult[]> {
  return fetchJson<JellyfinCollectionSyncResult[]>('/api/v1/collections/jellyfin/sync-all', {
    method: 'POST',
  });
}

export function formatBytesGb(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !Number.isFinite(bytes) || bytes <= 0) return '—';
  const gib = bytes / (1024 * 1024 * 1024);
  if (gib >= 1000) return `${(gib / 1024).toFixed(2)} TB`;
  if (gib >= 100) return `${gib.toFixed(0)} GB`;
  return `${gib.toFixed(1)} GB`;
}

export function formatDownloadedQuality(lib: LibraryInfo): string | null {
  if (!lib.has_file) return null;
  const parts: string[] = [];
  const base = (lib.quality_name || lib.resolution || '').trim();
  if (base) parts.push(base);
  if (lib.hdr_format && lib.hdr_format !== 'SDR') parts.push(lib.hdr_format);
  if (lib.audio_format && ['Atmos', 'DTS:X', 'TrueHD', 'DTS-HD MA'].includes(lib.audio_format)) {
    parts.push(lib.audio_format);
  }
  return parts.length > 0 ? parts.join(' · ') : 'On Disk';
}

export interface LibraryBrowseParams {
  q?: string;
  letter?: string;
  status?: 'all' | 'on_disk' | 'missing' | 'upcoming' | 'downloading' | 'unmonitored' | 'below_4k';
  watch?: 'all' | 'unwatched' | 'watched' | 'favorites';
  resolution?: '' | '2160p' | '1080p' | 'sd_720p';
  quality_source?: '' | 'remux' | 'bluray' | 'webdl' | 'webrip' | 'hdtv_sd';
  hdr_only?: boolean;
  atmos_only?: boolean;
  missing_subtitles?: boolean;
  profile_id?: string;
  min_size_gb?: number | null;
  audit_flag?:
    | ''
    | 'any'
    | 'botched_4k'
    | 'no_official_4k'
    | 'edition_mismatch'
    | 'upgrade_worthy'
    | 'below_hd'
    | 'original_audio_missing'
    | 'space_saver'
    | 'wrong_profile'
    | 'audio_or_hdr_note';
  genre?: string;
  exclude_genre?: boolean;
  tag?: string;
  year_min?: number | null;
  year_max?: number | null;
  min_score?: number | null;
  max_score?: number | null;
  sort?: 'title' | 'quality' | 'composite' | 'imdb' | 'year' | 'size' | 'runtime' | 'added';
  dir?: 'asc' | 'desc';
  limit?: number;
  offset?: number;
}

export interface DirectorRef {
  tmdb_person_id: number;
  name: string;
}

export interface ProfileFacet {
  id: string;
  name: string;
  count: number;
}

export interface LibraryBrowseFacets {
  profiles: ProfileFacet[];
  genres: string[];
  tags: string[];
}

export interface LibraryBrowseItem {
  imdb_id: string;
  tmdb_id: number | null;
  title: string;
  sort_title: string;
  year: number | null;
  runtime_min: number | null;
  original_lang: string | null;
  genres: string[];
  poster_path: string | null;
  overview: string | null;
  imdb_rating: number | null;
  imdb_votes: number | null;
  metacritic: number | null;
  rt_critic: number | null;
  composite_score: number | null;
  director: DirectorRef | null;
  library: LibraryInfo;
  transfer?: TransferSummary | null;
  audit_flags: AuditFlagKind[];
  recommended_profile_id: string | null;
  recommended_profile_name: string | null;
}

export interface LibraryBrowseResponse {
  total: number;
  library_total: number;
  filtered_total_bytes: number;
  limit: number;
  offset: number;
  letter_counts: Record<string, number>;
  facets: LibraryBrowseFacets;
  items: LibraryBrowseItem[];
}

export function scoreTone(score: number | null): string {
  if (score === null) return 'bg-zinc-800/80 text-zinc-400 border-zinc-700/70';
  if (score >= 82) return 'bg-emerald-500/12 text-emerald-300 border-emerald-500/35';
  if (score >= 70) return 'bg-amber-500/12 text-amber-300 border-amber-500/35';
  return 'bg-zinc-800 text-zinc-300 border-zinc-700/70';
}

export async function browseLibrary(
  params: LibraryBrowseParams,
  signal?: AbortSignal,
): Promise<LibraryBrowseResponse> {
  const qs = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value === undefined || value === null || value === '' || value === false) {
      continue;
    }
    if ((key === 'status' || key === 'watch') && value === 'all') {
      continue;
    }
    qs.set(key, String(value));
  }
  const suffix = qs.toString() ? `?${qs.toString()}` : '';
  return fetchJson<LibraryBrowseResponse>(`/api/v1/library/browse${suffix}`, { signal });
}

export interface SetMonitoredItemInput {
  imdb_id: string;
  arr_id: string;
  target?: string | null;
}

export interface SetMonitoredItemResult {
  imdb_id: string;
  arr_id: string;
  monitored: boolean;
  applied: boolean;
  error: string | null;
}

export interface SetMonitoredResponse {
  dry_run: boolean;
  monitored: boolean;
  updated: number;
  failed: number;
  results: SetMonitoredItemResult[];
}

export async function setMonitoredBatch(payload: {
  items: SetMonitoredItemInput[];
  monitored: boolean;
  confirm: boolean;
}): Promise<SetMonitoredResponse> {
  return fetchJson<SetMonitoredResponse>('/api/v1/actions/set-monitored', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  });
}

export interface AddItemsToJellyfinCollectionResponse {
  dry_run: boolean;
  jellyfin_configured: boolean;
  collection_name: string;
  jellyfin_collection_id: string | null;
  requested_count: number;
  matched_jellyfin_count: number;
  unmatched_count: number;
  added_count: number;
  message: string;
}

export async function addItemsToJellyfinCollection(payload: {
  collection_name: string;
  imdb_ids: string[];
  confirm: boolean;
}): Promise<AddItemsToJellyfinCollectionResponse> {
  return fetchJson<AddItemsToJellyfinCollectionResponse>('/api/v1/collections/jellyfin/add-items', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(payload),
  });
}

export async function rescanLibraryMovies(
  items: Array<{ imdb_id: string; arr_id: string; target?: string | null }>,
): Promise<{ refreshed: number; failed: number; message: string }> {
  return fetchJson('/api/v1/actions/rescan-movies', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ items }),
  });
}

export function subscribeToJobs(
  onEvent: (ev: JobEvent) => void,
  opts?: {
    onOpen?: () => void;
    onError?: () => void;
    onResync?: () => void;
  },
): () => void {
  const es = new EventSource('/api/v1/jobs/stream');
  es.onopen = () => {
    opts?.onOpen?.();
  };
  es.onerror = () => {
    opts?.onError?.();
  };
  es.addEventListener('job', (event: MessageEvent<string>) => {
    try {
      const parsed = JSON.parse(event.data) as JobEvent;
      onEvent(parsed);
    } catch {
      // ignore malformed frames
    }
  });
  es.addEventListener('resync', () => {
    opts?.onResync?.();
  });
  return () => es.close();
}
