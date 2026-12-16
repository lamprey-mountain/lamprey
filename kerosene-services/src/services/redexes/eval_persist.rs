use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::v1::types::redex::{Eval, EvalInputSummary, EvalLogEntry, EvalStatus};
use common::v1::types::util::Time;
use common::v1::types::{ChannelId, DeployId, EvalId, MessageSync, RedexId};
use dashmap::DashMap;
use tokio::sync::{broadcast, mpsc, watch};
use tracing::warn;

use crate::prelude::*;

use super::eval::{EvalStore, send_redex_stream};
use super::{ActiveEval, EvalWatchState, RedexStreamEvent};

const LOG_BATCH_SIZE: usize = 64;
const LOG_FLUSH_INTERVAL: Duration = Duration::from_millis(100);
const TERMINAL_PERSIST_RETRY_DELAY: Duration = Duration::from_millis(10);

pub(super) enum PersistEvent {
    BroadcastCreate(Eval),
    Log(EvalLogEntry),
    Status(EvalStatus),
    HttpResponse {
        status: u16,
        headers: HashMap<String, String>,
    },
    StreamClosed {
        saw_terminal: bool,
    },
}

pub(super) enum TerminalPersistOutcome {
    Transitioned,
    AlreadyTerminal(Option<Eval>),
    Failed(Error),
}

pub(super) struct PersistenceContext {
    pub(super) eval_id: EvalId,
    pub(super) redex_id: RedexId,
    pub(super) deploy_id: DeployId,
    pub(super) channel_id: ChannelId,
    pub(super) created_at: Time,
    pub(super) initial_input: EvalInputSummary,
    pub(super) finalized: Arc<AtomicBool>,
    pub(super) eval_tx: watch::Sender<EvalWatchState>,
    pub(super) handles: Arc<DashMap<EvalId, ActiveEval>>,
    pub(super) redex_txs: Arc<DashMap<RedexId, broadcast::Sender<RedexStreamEvent>>>,
    pub(super) store: Arc<dyn EvalStore>,
}

/// spawn the ordered persistence worker for a running eval
///
/// drains queued events in order so DB writes, log batches, and room broadcasts never block
/// caller-facing event forwarding.
pub(super) fn spawn_persistence_worker(
    ctx: PersistenceContext,
    mut persist_rx: mpsc::UnboundedReceiver<PersistEvent>,
) {
    tokio::spawn(async move {
        let PersistenceContext {
            eval_id,
            redex_id,
            deploy_id,
            channel_id,
            created_at,
            initial_input,
            finalized,
            eval_tx,
            handles,
            redex_txs,
            store,
        } = ctx;

        let mut current_input = initial_input;
        let mut pending_logs: Vec<EvalLogEntry> = Vec::new();

        loop {
            let next_msg = if pending_logs.is_empty() {
                persist_rx.recv().await
            } else {
                tokio::select! {
                    msg = persist_rx.recv() => msg,
                    _ = tokio::time::sleep(LOG_FLUSH_INTERVAL) => {
                        flush_eval_logs(&*store, eval_id, &mut pending_logs).await;
                        continue;
                    }
                }
            };

            let Some(msg) = next_msg else {
                break;
            };

            match msg {
                PersistEvent::BroadcastCreate(created) => {
                    store
                        .broadcast_room(
                            channel_id,
                            MessageSync::ScriptRunCreate {
                                channel_id,
                                run: created,
                            },
                        )
                        .await;
                }
                PersistEvent::Log(entry) => {
                    pending_logs.push(entry);
                    if pending_logs.len() >= LOG_BATCH_SIZE {
                        flush_eval_logs(&*store, eval_id, &mut pending_logs).await;
                    }
                }
                PersistEvent::Status(status) => {
                    let is_terminal = status.is_terminal();

                    if is_terminal {
                        flush_eval_logs(&*store, eval_id, &mut pending_logs).await;
                    }

                    if finalized.load(Ordering::Acquire) {
                        if is_terminal {
                            break;
                        }
                        continue;
                    }

                    if !is_terminal {
                        match store.update_status(eval_id, status.clone()).await {
                            Ok(true) => {
                                let updated_eval = Eval {
                                    id: eval_id,
                                    redex_id,
                                    deploy_id,
                                    created_at,
                                    stopped_at: None,
                                    status,
                                    input: current_input.clone(),
                                };
                                eval_tx
                                    .send_replace(EvalWatchState::Snapshot(updated_eval.clone()));
                                send_redex_stream(
                                    &redex_txs,
                                    redex_id,
                                    RedexStreamEvent::EvalUpdate {
                                        eval: Box::new(updated_eval.clone()),
                                    },
                                );
                                store
                                    .broadcast_room(
                                        channel_id,
                                        MessageSync::ScriptRunUpdate {
                                            channel_id,
                                            run: updated_eval,
                                        },
                                    )
                                    .await;
                            }
                            Ok(false) => {}
                            Err(err) => {
                                warn!(
                                    "failed to persist non-terminal status {status:?} for eval {eval_id}: {err}"
                                );
                            }
                        }
                        continue;
                    }

                    match persist_terminal_status(&*store, eval_id, status.clone()).await {
                        TerminalPersistOutcome::Transitioned => {
                            finalized.store(true, Ordering::Release);
                            let updated_eval = Eval {
                                id: eval_id,
                                redex_id,
                                deploy_id,
                                created_at,
                                stopped_at: Some(Time::now_utc()),
                                status,
                                input: current_input.clone(),
                            };
                            eval_tx.send_replace(EvalWatchState::Snapshot(updated_eval.clone()));
                            send_redex_stream(
                                &redex_txs,
                                redex_id,
                                RedexStreamEvent::EvalUpdate {
                                    eval: Box::new(updated_eval.clone()),
                                },
                            );
                            store
                                .broadcast_room(
                                    channel_id,
                                    MessageSync::ScriptRunUpdate {
                                        channel_id,
                                        run: updated_eval,
                                    },
                                )
                                .await;
                        }
                        TerminalPersistOutcome::AlreadyTerminal(Some(persisted)) => {
                            finalized.store(true, Ordering::Release);
                            publish_terminal_if_pending(&eval_tx, persisted);
                        }
                        TerminalPersistOutcome::AlreadyTerminal(None) => {
                            let msg = format!(
                                "failed to confirm terminal status {status:?} for eval {eval_id} in storage"
                            );
                            warn!("{msg}");
                            publish_failure_if_pending(&eval_tx, msg);
                        }
                        TerminalPersistOutcome::Failed(err) => {
                            let msg = format!(
                                "failed to persist terminal status {status:?} for eval {eval_id}: {err}"
                            );
                            warn!("{msg}");
                            publish_failure_if_pending(&eval_tx, msg);
                        }
                    }

                    break;
                }
                PersistEvent::HttpResponse { status, headers } => {
                    if let EvalInputSummary::Http { request } = &mut current_input {
                        request.response_status = status;
                        request.response_headers = headers;

                        if let Err(err) = store.update_input(eval_id, &current_input).await {
                            warn!(
                                "failed to persist http response metadata for eval {eval_id}: {err}"
                            );
                        }
                    }
                }
                PersistEvent::StreamClosed { saw_terminal } => {
                    flush_eval_logs(&*store, eval_id, &mut pending_logs).await;
                    if !saw_terminal && !finalized.load(Ordering::Acquire) {
                        handle_early_stream_close(
                            &*store,
                            eval_id,
                            redex_id,
                            deploy_id,
                            channel_id,
                            created_at,
                            &current_input,
                            &finalized,
                            &eval_tx,
                            &redex_txs,
                        )
                        .await;
                    }
                    break;
                }
            }
        }

        flush_eval_logs(&*store, eval_id, &mut pending_logs).await;
        handles.remove(&eval_id);
    });
}

/// persist a terminal eval status with bounded retry and storage reconciliation
///
/// keeps storage errors distinct from lost conditional updates and confirms competing terminal
/// writes against the persisted row before reporting failure.
pub(super) async fn persist_terminal_status(
    store: &dyn EvalStore,
    eval_id: EvalId,
    status: EvalStatus,
) -> TerminalPersistOutcome {
    for attempt in 0..2 {
        if attempt > 0 {
            tokio::time::sleep(TERMINAL_PERSIST_RETRY_DELAY).await;
        }
        match store.update_status(eval_id, status.clone()).await {
            Ok(true) => return TerminalPersistOutcome::Transitioned,
            Ok(false) => match store.get_eval(eval_id).await {
                Ok(Some(row)) if row.status.is_terminal() => {
                    return TerminalPersistOutcome::AlreadyTerminal(Some(row));
                }
                Ok(_) => return TerminalPersistOutcome::AlreadyTerminal(None),
                Err(err) => {
                    if attempt == 1 {
                        return TerminalPersistOutcome::Failed(err);
                    }
                }
            },
            Err(err) => {
                if let Ok(Some(row)) = store.get_eval(eval_id).await
                    && row.status.is_terminal()
                {
                    return TerminalPersistOutcome::AlreadyTerminal(Some(row));
                }
                if attempt == 1 {
                    return TerminalPersistOutcome::Failed(err);
                }
            }
        }
    }
    TerminalPersistOutcome::AlreadyTerminal(None)
}

fn publish_terminal_if_pending(eval_tx: &watch::Sender<EvalWatchState>, eval: Eval) {
    eval_tx.send_if_modified(|state| match state {
        EvalWatchState::Snapshot(existing) if existing.status.is_terminal() => false,
        _ => {
            *state = EvalWatchState::Snapshot(eval);
            true
        }
    });
}

fn publish_failure_if_pending(eval_tx: &watch::Sender<EvalWatchState>, msg: String) {
    eval_tx.send_if_modified(|state| match state {
        EvalWatchState::Snapshot(existing) if existing.status.is_terminal() => false,
        _ => {
            *state = EvalWatchState::Failed(msg);
            true
        }
    });
}

#[allow(clippy::too_many_arguments)]
async fn handle_early_stream_close(
    store: &dyn EvalStore,
    eval_id: EvalId,
    redex_id: RedexId,
    deploy_id: DeployId,
    channel_id: ChannelId,
    created_at: Time,
    current_input: &EvalInputSummary,
    finalized: &AtomicBool,
    eval_tx: &watch::Sender<EvalWatchState>,
    redex_txs: &DashMap<RedexId, broadcast::Sender<RedexStreamEvent>>,
) {
    if let Ok(Some(persisted)) = store.get_eval(eval_id).await
        && persisted.status.is_terminal()
    {
        finalized.store(true, Ordering::Release);
        publish_terminal_if_pending(eval_tx, persisted);
        return;
    }

    match persist_terminal_status(store, eval_id, EvalStatus::Crashed).await {
        TerminalPersistOutcome::Transitioned => {
            finalized.store(true, Ordering::Release);
            let crashed_eval = Eval {
                id: eval_id,
                redex_id,
                deploy_id,
                created_at,
                stopped_at: Some(Time::now_utc()),
                status: EvalStatus::Crashed,
                input: current_input.clone(),
            };
            send_redex_stream(
                redex_txs,
                redex_id,
                RedexStreamEvent::EvalUpdate {
                    eval: Box::new(crashed_eval.clone()),
                },
            );
            store
                .broadcast_room(
                    channel_id,
                    MessageSync::ScriptRunUpdate {
                        channel_id,
                        run: crashed_eval,
                    },
                )
                .await;
            let msg =
                format!("eval {eval_id} event stream closed before emitting a terminal status");
            warn!("{msg}");
            publish_failure_if_pending(eval_tx, msg);
        }
        TerminalPersistOutcome::AlreadyTerminal(Some(persisted)) => {
            finalized.store(true, Ordering::Release);
            publish_terminal_if_pending(eval_tx, persisted);
        }
        TerminalPersistOutcome::AlreadyTerminal(None) => {
            let msg = format!(
                "eval {eval_id} event stream closed without terminal status and row could not be finalized"
            );
            warn!("{msg}");
            publish_failure_if_pending(eval_tx, msg);
        }
        TerminalPersistOutcome::Failed(err) => {
            let msg = format!(
                "eval {eval_id} event stream closed without terminal status and failed to persist Crashed: {err}"
            );
            warn!("{msg}");
            publish_failure_if_pending(eval_tx, msg);
        }
    }
}

async fn flush_eval_logs(
    store: &dyn EvalStore,
    eval_id: EvalId,
    pending_logs: &mut Vec<EvalLogEntry>,
) {
    if pending_logs.is_empty() {
        return;
    }
    let batch = std::mem::take(pending_logs);
    if let Err(err) = store.insert_logs(eval_id, &batch).await {
        warn!(
            "failed to insert {} log entries for eval {eval_id}: {err}",
            batch.len()
        );
    }
}
