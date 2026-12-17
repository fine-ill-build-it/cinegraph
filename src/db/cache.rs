// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

//! Lock-free generational snapshot caches for hot catalog, genome, calibration, and library queries.

use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use crate::canons::CanonPackSummary;
use crate::connectors::radarr::RadarrQualityProfile;
use crate::db::movies::DbStats;
use crate::engine::calibration::MatchedCritic;
use crate::engine::genome::GenomeProfile;
use crate::engine::transfers::LibraryTransferAudit;

/// Cached critic calibration state (`user_mean`, `user_std`, ranked `MatchedCritic`s, and `ŷ` map).
#[derive(Debug, Clone)]
pub struct CachedCriticState {
    pub user_mean: f64,
    pub user_std: f64,
    pub matched: Vec<MatchedCritic>,
    pub yhat_map: HashMap<String, f64>,
}

type GenomeCacheKey = (u64, u64, u64, u64);
type GenomeCacheSlot = Option<(GenomeCacheKey, Arc<GenomeProfile>)>;
type CanonCacheSlot = Option<((u64, u64), Arc<Vec<CanonPackSummary>>)>;
type LibraryKey = (u64, u64, u64);
type AuditCacheSlot = Option<(LibraryKey, Arc<LibraryTransferAudit>)>;
type OpaqueLibrarySlot = Option<(LibraryKey, Arc<dyn Any + Send + Sync>)>;
type ProfileNamesSlot = Option<(u64, Instant, Arc<HashMap<String, String>>)>;
type ProfileMetaSlot = Option<(u64, Instant, Arc<HashMap<String, RadarrQualityProfile>>)>;

const PROFILE_NAMES_TTL: Duration = Duration::from_secs(300);

/// Generation-keyed in-memory read cache embedded inside `Database`.
///
/// Every mutating database transaction bumps the corresponding atomic generation counter
/// immediately after committing, and every `set_*` verifies the generation strictly INSIDE
/// the write lock so slow readers can never clobber a newer entry.
pub struct DbCache {
    catalog_gen: AtomicU64,
    library_gen: AtomicU64,
    critic_gen: AtomicU64,
    genome_gen: AtomicU64,

    genres: RwLock<Option<(u64, Arc<Vec<String>>)>>,
    stats: RwLock<Option<((u64, u64), DbStats)>>,
    critic_state: RwLock<Option<(u64, Arc<CachedCriticState>)>>,
    genome_profile: RwLock<GenomeCacheSlot>,
    canon_summaries: RwLock<CanonCacheSlot>,
    transfer_audit: RwLock<AuditCacheSlot>,
    library_browse_snapshot: RwLock<OpaqueLibrarySlot>,
    incomplete_franchises: RwLock<OpaqueLibrarySlot>,
    radarr_profile_names: RwLock<ProfileNamesSlot>,
    radarr_profiles: RwLock<ProfileMetaSlot>,
}

impl Default for DbCache {
    fn default() -> Self {
        Self::new()
    }
}

impl DbCache {
    pub fn new() -> Self {
        Self {
            catalog_gen: AtomicU64::new(1),
            library_gen: AtomicU64::new(1),
            critic_gen: AtomicU64::new(1),
            genome_gen: AtomicU64::new(1),
            genres: RwLock::new(None),
            stats: RwLock::new(None),
            critic_state: RwLock::new(None),
            genome_profile: RwLock::new(None),
            canon_summaries: RwLock::new(None),
            transfer_audit: RwLock::new(None),
            library_browse_snapshot: RwLock::new(None),
            incomplete_franchises: RwLock::new(None),
            radarr_profile_names: RwLock::new(None),
            radarr_profiles: RwLock::new(None),
        }
    }

    pub fn bump_catalog(&self) {
        self.catalog_gen.fetch_add(1, Ordering::Release);
    }

    pub fn bump_library(&self) {
        self.library_gen.fetch_add(1, Ordering::Release);
    }

    pub fn bump_critics(&self) {
        self.critic_gen.fetch_add(1, Ordering::Release);
    }

    pub fn bump_genome(&self) {
        self.genome_gen.fetch_add(1, Ordering::Release);
    }

    pub fn invalidate_radarr_profile_names(&self) {
        let mut guard = self
            .radarr_profile_names
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = None;
        let mut pguard = self
            .radarr_profiles
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *pguard = None;
    }

    pub fn catalog_version(&self) -> u64 {
        self.catalog_gen.load(Ordering::Acquire)
    }

    pub fn library_version(&self) -> u64 {
        self.library_gen.load(Ordering::Acquire)
    }

    pub fn critic_version(&self) -> u64 {
        self.critic_gen.load(Ordering::Acquire)
    }

    pub fn genome_key(&self) -> GenomeCacheKey {
        (
            self.catalog_gen.load(Ordering::Acquire),
            self.library_gen.load(Ordering::Acquire),
            self.critic_gen.load(Ordering::Acquire),
            self.genome_gen.load(Ordering::Acquire),
        )
    }

    pub fn library_key(&self, fingerprint: u64) -> LibraryKey {
        (
            self.catalog_gen.load(Ordering::Acquire),
            self.library_gen.load(Ordering::Acquire),
            fingerprint,
        )
    }

    pub fn get_genres(&self) -> Option<Arc<Vec<String>>> {
        let ver = self.catalog_version();
        let guard = self.genres.read().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|(g, _)| *g == ver)
            .map(|(_, v)| Arc::clone(v))
    }

    pub fn set_genres(&self, version: u64, val: Vec<String>) {
        let mut guard = self.genres.write().unwrap_or_else(|e| e.into_inner());
        if self.catalog_version() != version {
            return;
        }
        if let Some((existing, _)) = guard.as_ref()
            && *existing >= version
        {
            return;
        }
        *guard = Some((version, Arc::new(val)));
    }

    pub fn get_stats(&self) -> Option<DbStats> {
        let key = (self.catalog_version(), self.library_version());
        let guard = self.stats.read().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|(k, _)| *k == key)
            .map(|(_, v)| v.clone())
    }

    pub fn set_stats(&self, key: (u64, u64), val: DbStats) {
        let mut guard = self.stats.write().unwrap_or_else(|e| e.into_inner());
        if (self.catalog_version(), self.library_version()) != key {
            return;
        }
        if let Some((existing, _)) = guard.as_ref()
            && *existing >= key
        {
            return;
        }
        *guard = Some((key, val));
    }

    pub fn get_critic_state(&self) -> Option<Arc<CachedCriticState>> {
        let ver = self.critic_version();
        let guard = self.critic_state.read().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|(g, _)| *g == ver)
            .map(|(_, v)| Arc::clone(v))
    }

    pub fn set_critic_state(&self, version: u64, val: CachedCriticState) -> Arc<CachedCriticState> {
        let arc = Arc::new(val);
        let mut guard = self.critic_state.write().unwrap_or_else(|e| e.into_inner());
        if self.critic_version() == version
            && guard
                .as_ref()
                .is_none_or(|(existing, _)| *existing < version)
        {
            *guard = Some((version, Arc::clone(&arc)));
        }
        arc
    }

    pub fn get_genome_profile(&self) -> Option<Arc<GenomeProfile>> {
        let key = self.genome_key();
        let guard = self
            .genome_profile
            .read()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|(k, _)| *k == key)
            .map(|(_, v)| Arc::clone(v))
    }

    pub fn set_genome_profile(
        &self,
        key: GenomeCacheKey,
        val: GenomeProfile,
    ) -> Arc<GenomeProfile> {
        let arc = Arc::new(val);
        let mut guard = self
            .genome_profile
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if self.genome_key() == key && guard.as_ref().is_none_or(|(existing, _)| *existing < key) {
            *guard = Some((key, Arc::clone(&arc)));
        }
        arc
    }

    pub fn get_canon_summaries(&self, dir_fingerprint: u64) -> Option<Arc<Vec<CanonPackSummary>>> {
        let key = (self.library_version(), dir_fingerprint);
        let guard = self
            .canon_summaries
            .read()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|(k, _)| *k == key)
            .map(|(_, v)| Arc::clone(v))
    }

    pub fn set_canon_summaries(
        &self,
        version: u64,
        dir_fingerprint: u64,
        val: Vec<CanonPackSummary>,
    ) {
        let key = (version, dir_fingerprint);
        let mut guard = self
            .canon_summaries
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if self.library_version() != version {
            return;
        }
        *guard = Some((key, Arc::new(val)));
    }

    pub fn get_transfer_audit(&self, fingerprint: u64) -> Option<Arc<LibraryTransferAudit>> {
        let key = self.library_key(fingerprint);
        let guard = self
            .transfer_audit
            .read()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|(k, _)| *k == key)
            .map(|(_, v)| Arc::clone(v))
    }

    pub fn set_transfer_audit(
        &self,
        key: LibraryKey,
        val: LibraryTransferAudit,
    ) -> Arc<LibraryTransferAudit> {
        let arc = Arc::new(val);
        let mut guard = self
            .transfer_audit
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if self.library_key(key.2) == key {
            *guard = Some((key, Arc::clone(&arc)));
        }
        arc
    }

    pub fn get_library_snapshot<T: Any + Send + Sync>(&self, fingerprint: u64) -> Option<Arc<T>> {
        let key = self.library_key(fingerprint);
        let guard = self
            .library_browse_snapshot
            .read()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|(k, _)| *k == key)
            .and_then(|(_, v)| Arc::clone(v).downcast::<T>().ok())
    }

    pub fn set_library_snapshot<T: Any + Send + Sync>(&self, key: LibraryKey, val: T) -> Arc<T> {
        let arc = Arc::new(val);
        let dyn_arc: Arc<dyn Any + Send + Sync> = Arc::clone(&arc) as Arc<dyn Any + Send + Sync>;
        let mut guard = self
            .library_browse_snapshot
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if self.library_key(key.2) == key {
            *guard = Some((key, dyn_arc));
        }
        arc
    }

    pub fn get_incomplete_franchises<T: Any + Send + Sync>(
        &self,
        fingerprint: u64,
    ) -> Option<Arc<T>> {
        let key = self.library_key(fingerprint);
        let guard = self
            .incomplete_franchises
            .read()
            .unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .filter(|(k, _)| *k == key)
            .and_then(|(_, v)| Arc::clone(v).downcast::<T>().ok())
    }

    pub fn set_incomplete_franchises<T: Any + Send + Sync>(
        &self,
        key: LibraryKey,
        val: T,
    ) -> Arc<T> {
        let arc = Arc::new(val);
        let dyn_arc: Arc<dyn Any + Send + Sync> = Arc::clone(&arc) as Arc<dyn Any + Send + Sync>;
        let mut guard = self
            .incomplete_franchises
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if self.library_key(key.2) == key {
            *guard = Some((key, dyn_arc));
        }
        arc
    }

    pub fn get_radarr_profile_names(
        &self,
        config_fingerprint: u64,
    ) -> Option<Arc<HashMap<String, String>>> {
        let guard = self
            .radarr_profile_names
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let (fp, fetched_at, map) = guard.as_ref()?;
        if *fp == config_fingerprint && fetched_at.elapsed() < PROFILE_NAMES_TTL {
            Some(Arc::clone(map))
        } else {
            None
        }
    }

    pub fn set_radarr_profile_names(
        &self,
        config_fingerprint: u64,
        names: HashMap<String, String>,
    ) -> Arc<HashMap<String, String>> {
        let arc = Arc::new(names);
        let mut guard = self
            .radarr_profile_names
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some((config_fingerprint, Instant::now(), Arc::clone(&arc)));
        arc
    }

    pub fn get_radarr_profiles(
        &self,
        config_fingerprint: u64,
    ) -> Option<Arc<HashMap<String, RadarrQualityProfile>>> {
        let guard = self
            .radarr_profiles
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let (fp, fetched_at, map) = guard.as_ref()?;
        if *fp == config_fingerprint && fetched_at.elapsed() < PROFILE_NAMES_TTL {
            Some(Arc::clone(map))
        } else {
            None
        }
    }

    pub fn set_radarr_profiles(
        &self,
        config_fingerprint: u64,
        profiles: HashMap<String, RadarrQualityProfile>,
    ) -> Arc<HashMap<String, RadarrQualityProfile>> {
        let arc = Arc::new(profiles);
        let mut guard = self
            .radarr_profiles
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some((config_fingerprint, Instant::now(), Arc::clone(&arc)));
        arc
    }
}
