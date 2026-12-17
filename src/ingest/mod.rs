// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

pub mod critics;
pub mod imdb;
pub mod omdb;
pub mod tmdb;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use serde::Serialize;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, broadcast};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobEvent {
    pub seq: u64,
    pub job_id: String,
    pub kind: String,
    pub status: JobStatus,
    pub phase: String,
    pub message: String,
    pub processed: u64,
    pub total: Option<u64>,
    pub percent: Option<u8>,
    pub timestamp: String,
}

#[derive(Clone)]
struct JobLane {
    sem: Arc<Semaphore>,
    /// Total jobs either currently executing or waiting in this lane.
    in_flight: Arc<AtomicUsize>,
}

/// RAII reservation representing either a running or queued job in a lane.
/// Holds the queue slot until the job finishes and drops cleanly even on panic/cancellation.
pub struct QueuedJobSlot {
    lane: JobLane,
    position: usize,
}

impl QueuedJobSlot {
    /// 0 means it can start immediately; >= 1 means N jobs are ahead of it.
    pub fn queue_position(&self) -> usize {
        self.position
    }

    pub async fn acquire_run_guard(self) -> Option<ActiveJobGuard> {
        let permit = self.lane.sem.clone().acquire_owned().await.ok()?;
        let lane = self.lane.clone();
        // Prevent QueuedJobSlot::drop from decrementing in_flight; ActiveJobGuard now owns the count.
        std::mem::forget(self);
        Some(ActiveJobGuard {
            _permit: permit,
            in_flight: lane.in_flight,
        })
    }
}

impl Drop for QueuedJobSlot {
    fn drop(&mut self) {
        self.lane.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

/// RAII guard enforcing single-flight execution per job kind (`imdb_sync`, `library_sync`, `tmdb_enrich`, `omdb_enrich`, `critics_sync`).
pub struct ActiveJobGuard {
    _permit: OwnedSemaphorePermit,
    in_flight: Arc<AtomicUsize>,
}

impl Drop for ActiveJobGuard {
    fn drop(&mut self) {
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone)]
pub struct JobHub {
    tx: broadcast::Sender<JobEvent>,
    history: Arc<Mutex<VecDeque<JobEvent>>>,
    seq: Arc<AtomicU64>,
    lanes: Arc<Mutex<HashMap<String, JobLane>>>,
}

impl Default for JobHub {
    fn default() -> Self {
        Self::new()
    }
}

impl JobHub {
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self {
            tx,
            history: Arc::new(Mutex::new(VecDeque::with_capacity(64))),
            seq: Arc::new(AtomicU64::new(1)),
            lanes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn new_job_id(&self) -> String {
        Uuid::new_v4().to_string()
    }

    fn lane(&self, kind: &str) -> JobLane {
        let mut map = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(kind.to_string())
            .or_insert_with(|| JobLane {
                sem: Arc::new(Semaphore::new(1)),
                in_flight: Arc::new(AtomicUsize::new(0)),
            })
            .clone()
    }

    /// Acquires an exclusive single-flight guard for `kind` immediately (non-blocking).
    /// Returns `None` if a job of that kind is already running or queued.
    pub fn try_acquire_job(&self, kind: &str) -> Option<ActiveJobGuard> {
        let lane = self.lane(kind);
        let permit = lane.sem.clone().try_acquire_owned().ok()?;
        lane.in_flight.fetch_add(1, Ordering::AcqRel);
        Some(ActiveJobGuard {
            _permit: permit,
            in_flight: lane.in_flight,
        })
    }

    /// Reserves a FIFO queue slot for `kind` up to `max_in_flight` total (running + waiting).
    /// Returns `None` only if the lane queue is already full.
    pub fn reserve_queued_job(&self, kind: &str, max_in_flight: usize) -> Option<QueuedJobSlot> {
        let lane = self.lane(kind);
        let cap = max_in_flight.max(1);
        let mut cur = lane.in_flight.load(Ordering::Acquire);
        loop {
            if cur >= cap {
                return None;
            }
            match lane.in_flight.compare_exchange_weak(
                cur,
                cur + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(QueuedJobSlot {
                        lane,
                        position: cur,
                    });
                }
                Err(actual) => cur = actual,
            }
        }
    }

    /// Returns a snapshot of active + queued counts per lane (only lanes with >= 1 job).
    pub fn queue_snapshot(&self) -> HashMap<String, usize> {
        let map = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .filter_map(|(k, lane)| {
                let count = lane.in_flight.load(Ordering::Acquire);
                if count > 0 {
                    Some((k.clone(), count))
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<JobEvent> {
        self.tx.subscribe()
    }

    pub fn recent_events(&self) -> Vec<JobEvent> {
        self.history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn emit(&self, event: JobEvent) {
        {
            let mut history = self.history.lock().unwrap_or_else(|e| e.into_inner());
            if history.len() >= 50 {
                history.pop_front();
            }
            history.push_back(event.clone());
        }
        let _ = self.tx.send(event);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn progress(
        &self,
        job_id: &str,
        kind: &str,
        status: JobStatus,
        phase: impl Into<String>,
        message: impl Into<String>,
        processed: u64,
        total: Option<u64>,
    ) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let percent = total
            .filter(|&t| t > 0)
            .map(|t| ((u128::from(processed.min(t)) * 100) / u128::from(t)) as u8);
        self.emit(JobEvent {
            seq,
            job_id: job_id.to_string(),
            kind: kind.to_string(),
            status,
            phase: phase.into(),
            message: message.into(),
            processed,
            total,
            percent,
            timestamp: Timestamp::now().to_string(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_flight_guard_blocks_overlapping_jobs_until_dropped() {
        let hub = JobHub::new();
        let g1 = hub.try_acquire_job("imdb_sync");
        assert!(g1.is_some());
        assert!(hub.try_acquire_job("imdb_sync").is_none());
        assert!(hub.try_acquire_job("library_sync").is_some());
        drop(g1);
        assert!(hub.try_acquire_job("imdb_sync").is_some());
    }

    #[tokio::test]
    async fn fifo_queue_runs_second_job_after_first_completes() {
        let hub = JobHub::new();
        let slot1 = hub.reserve_queued_job("omdb_enrich", 4).unwrap();
        assert_eq!(slot1.queue_position(), 0);
        let slot2 = hub.reserve_queued_job("omdb_enrich", 4).unwrap();
        assert_eq!(slot2.queue_position(), 1);
        assert_eq!(hub.queue_snapshot().get("omdb_enrich").copied(), Some(2));

        let guard1 = slot1.acquire_run_guard().await.unwrap();
        let hub_task = hub.clone();
        let handle = tokio::spawn(async move {
            let guard2 = slot2.acquire_run_guard().await.unwrap();
            assert_eq!(
                hub_task.queue_snapshot().get("omdb_enrich").copied(),
                Some(1)
            );
            drop(guard2);
        });

        drop(guard1);
        handle.await.unwrap();
        assert!(hub.queue_snapshot().is_empty());
    }

    #[test]
    fn progress_percentage_handles_u64_max_without_overflow() {
        let hub = JobHub::new();
        let mut rx = hub.subscribe();
        hub.progress(
            "j-max",
            "test",
            JobStatus::Running,
            "phase",
            "max values",
            u64::MAX,
            Some(u64::MAX),
        );
        let ev = rx.try_recv().unwrap();
        assert_eq!(ev.percent, Some(100));

        hub.progress(
            "j-zero",
            "test",
            JobStatus::Running,
            "phase",
            "zero total",
            1,
            Some(0),
        );
        let ev0 = rx.try_recv().unwrap();
        assert_eq!(ev0.percent, None);
    }
}
