// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::State;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::stream::{self, Stream, StreamExt};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;

use crate::api::AppState;
use crate::ingest::JobEvent;

fn to_sse_event(ev: JobEvent) -> Result<Event, Infallible> {
    let data = serde_json::to_string(&ev).unwrap_or_else(|_| "{}".to_string());
    Ok(Event::default().event("job").data(data))
}

pub async fn job_stream(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    // Subscribe BEFORE snapshotting history so events emitted concurrently are never lost;
    // deduplicate overlapping events via strictly monotonic `seq`.
    let rx = state.jobs.subscribe();
    let recent = state.jobs.recent_events();
    let last_history_seq = recent.last().map(|e| e.seq).unwrap_or(0);

    let history_stream = stream::iter(recent.into_iter().map(to_sse_event));
    let live_stream = BroadcastStream::new(rx).filter_map(move |msg| async move {
        match msg {
            Ok(ev) if ev.seq > last_history_seq => Some(to_sse_event(ev)),
            Ok(_) => None,
            Err(BroadcastStreamRecvError::Lagged(skipped)) => Some(Ok(Event::default()
                .event("resync")
                .data(format!("{{\"reason\":\"lagged\",\"skipped\":{skipped}}}")))),
        }
    });

    Sse::new(history_stream.chain(live_stream)).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("ping"),
    )
}
