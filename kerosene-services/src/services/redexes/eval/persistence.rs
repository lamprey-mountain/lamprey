use std::collections::{HashMap, VecDeque};
use std::mem;
use std::sync::Mutex;
use std::time::Duration;

use common::v1::types::redex::{Eval, EvalInputSummary, EvalLogEntry, EvalLogSource, EvalStatus};
use common::v1::types::util::Time;
use common::v1::types::{ChannelId, DeployId, EvalId, MessageSync, RedexId};
use dashmap::DashMap;
use tokio::sync::{Notify, broadcast, mpsc, watch};
use tokio::time::{Instant, sleep, sleep_until};
use tracing::warn;

use crate::prelude::*;

use super::{
    ActiveEval, EvalStore, EvalWatchState, RedexStreamEvent, StopWaiter, send_redex_stream,
};

const LOG_BATCH_SIZE: usize = 64;
const LOG_FLUSH_INTERVAL: Duration = Duration::from_millis(100);
const STOP_SIGNAL_GRACE: Duration = Duration::from_millis(50);
const TERMINAL_PERSIST_RETRY_DELAY: Duration = Duration::from_millis(10);

pub(in crate::services::redexes) const MAX_PENDING_LOG_ENTRIES: usize = 1024;
pub(in crate::services::redexes) const MAX_PENDING_LOG_BYTES: usize = 512 * 1024;

pub(super) enum LifecycleEvent {
    BroadcastCreate(Eval),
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

struct QueuedLog {
    entry: EvalLogEntry,
    bytes: usize,
    queued_at: Instant,
}

#[derive(Default)]
struct LogQueueState {
    entries: VecDeque<QueuedLog>,
    total_bytes: usize,
    pending_dropped: u64,
}

/// bounded per-eval log buffer between the fast reader and persistence owner
///
/// enforces both entry count and byte budgets without blocking caller event forwarding or
/// dropping lifecycle transitions.
pub(super) struct BoundedLogQueue {
    max_entries: usize,
    max_bytes: usize,
    inner: Mutex<LogQueueState>,
    notify: Notify,
}

impl BoundedLogQueue {
    pub(super) fn new() -> Self {
        Self {
            max_entries: MAX_PENDING_LOG_ENTRIES,
            max_bytes: MAX_PENDING_LOG_BYTES,
            inner: Mutex::new(LogQueueState::default()),
            notify: Notify::new(),
        }
    }

    pub(super) fn push(&self, entry: EvalLogEntry) -> bool {
        let bytes = estimate_log_entry_bytes(&entry);
        let mut should_notify = false;
        {
            let mut state = self.inner.lock().unwrap();
            if state.entries.len() >= self.max_entries
                || state.total_bytes.saturating_add(bytes) > self.max_bytes
            {
                state.pending_dropped = state.pending_dropped.saturating_add(1);
                return false;
            }
            let was_empty = state.entries.is_empty();
            state.total_bytes = state.total_bytes.saturating_add(bytes);
            state.entries.push_back(QueuedLog {
                entry,
                bytes,
                queued_at: Instant::now(),
            });
            if was_empty || state.entries.len() == LOG_BATCH_SIZE {
                should_notify = true;
            }
        }
        if should_notify {
            self.notify.notify_one();
        }
        true
    }

    fn is_flush_due(&self, now: Instant) -> bool {
        let state = self.inner.lock().unwrap();
        if state.entries.len() >= LOG_BATCH_SIZE {
            return true;
        }
        state
            .entries
            .front()
            .is_some_and(|oldest| now >= oldest.queued_at + LOG_FLUSH_INTERVAL)
    }

    fn flush_deadline(&self) -> Option<Instant> {
        let state = self.inner.lock().unwrap();
        let oldest = state.entries.front()?;
        if state.entries.len() >= LOG_BATCH_SIZE {
            Some(oldest.queued_at)
        } else {
            Some(oldest.queued_at + LOG_FLUSH_INTERVAL)
        }
    }

    async fn notified(&self) {
        self.notify.notified().await;
    }

    fn take_batch(&self, max_count: usize) -> (Vec<EvalLogEntry>, u64) {
        let mut state = self.inner.lock().unwrap();
        let count = state.entries.len().min(max_count);
        let mut batch = Vec::with_capacity(count);
        for _ in 0..count {
            if let Some(queued) = state.entries.pop_front() {
                state.total_bytes = state.total_bytes.saturating_sub(queued.bytes);
                batch.push(queued.entry);
            }
        }
        if state.entries.is_empty() {
            state.total_bytes = 0;
        }
        let dropped = mem::take(&mut state.pending_dropped);
        (batch, dropped)
    }
}

fn estimate_log_entry_bytes(entry: &EvalLogEntry) -> usize {
    let source_bytes = match &entry.source {
        EvalLogSource::Redex { target, .. } => target.as_ref().map_or(0, String::len),
        EvalLogSource::Builtin { target } => target.len(),
        EvalLogSource::Runtime => 0,
    };
    let attr_bytes: usize = entry
        .attributes
        .0
        .iter()
        .map(|(k, v)| k.len().saturating_add(v.len()))
        .sum();
    entry
        .content
        .len()
        .saturating_add(source_bytes)
        .saturating_add(attr_bytes)
        .saturating_add(64)
}

enum NextWork {
    Lifecycle(Option<LifecycleEvent>),
    Stop(Option<StopWaiter>),
    StopDeadline,
    LogWake,
}

/// single task owning status persistence and event publication for one eval
///
/// serializes database transitions, watch snapshot updates, redex stream updates, and room sync
/// broadcasts so stop requests and deletion never overtake earlier lifecycle publications.
pub(super) struct PersistenceWorker {
    eval_id: EvalId,
    redex_id: RedexId,
    deploy_id: DeployId,
    channel_id: ChannelId,
    created_at: Time,
    current_input: EvalInputSummary,
    terminal_published: bool,
    stop_requested: bool,
    stop_grace_elapsed: bool,
    stop_deadline: Option<Instant>,
    stop_waiters: Vec<StopWaiter>,
    log_queue: Arc<BoundedLogQueue>,
    eval_tx: watch::Sender<EvalWatchState>,
    handles: Arc<DashMap<EvalId, ActiveEval>>,
    redex_txs: Arc<DashMap<RedexId, broadcast::Sender<RedexStreamEvent>>>,
    store: Arc<dyn EvalStore>,
}

impl PersistenceWorker {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        eval_id: EvalId,
        redex_id: RedexId,
        deploy_id: DeployId,
        channel_id: ChannelId,
        created_at: Time,
        initial_input: EvalInputSummary,
        log_queue: Arc<BoundedLogQueue>,
        eval_tx: watch::Sender<EvalWatchState>,
        handles: Arc<DashMap<EvalId, ActiveEval>>,
        redex_txs: Arc<DashMap<RedexId, broadcast::Sender<RedexStreamEvent>>>,
        store: Arc<dyn EvalStore>,
    ) -> Self {
        Self {
            eval_id,
            redex_id,
            deploy_id,
            channel_id,
            created_at,
            current_input: initial_input,
            terminal_published: false,
            stop_requested: false,
            stop_grace_elapsed: false,
            stop_deadline: None,
            stop_waiters: Vec::new(),
            log_queue,
            eval_tx,
            handles,
            redex_txs,
            store,
        }
    }

    pub(super) fn spawn(
        self,
        lifecycle_rx: mpsc::UnboundedReceiver<LifecycleEvent>,
        stop_rx: mpsc::UnboundedReceiver<StopWaiter>,
    ) {
        tokio::spawn(self.run(lifecycle_rx, stop_rx));
    }

    async fn run(
        mut self,
        mut lifecycle_rx: mpsc::UnboundedReceiver<LifecycleEvent>,
        mut stop_rx: mpsc::UnboundedReceiver<StopWaiter>,
    ) {
        let mut stop_rx_closed = false;
        let final_result: Result<()>;

        loop {
            while !stop_rx_closed {
                match stop_rx.try_recv() {
                    Ok(waiter) => self.accept_stop_waiter(waiter),
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        stop_rx_closed = true;
                        break;
                    }
                }
            }

            if self.log_queue.is_flush_due(Instant::now()) {
                self.flush_logs(false).await;
            }

            let log_deadline = self.log_queue.flush_deadline();
            let stop_deadline = self.stop_deadline;

            let work = tokio::select! {
                biased;

                msg = lifecycle_rx.recv() => NextWork::Lifecycle(msg),
                waiter = stop_rx.recv(), if !stop_rx_closed => NextWork::Stop(waiter),
                _ = async {
                    if let Some(deadline) = stop_deadline {
                        sleep_until(deadline).await;
                    }
                }, if stop_deadline.is_some() => NextWork::StopDeadline,
                _ = async {
                    if let Some(deadline) = log_deadline {
                        sleep_until(deadline).await;
                    }
                }, if log_deadline.is_some() => NextWork::LogWake,
                _ = self.log_queue.notified() => NextWork::LogWake,
            };

            match work {
                NextWork::Lifecycle(Some(event)) => {
                    if let Some(done_result) = self
                        .handle_lifecycle_event(event, &mut stop_rx, &mut stop_rx_closed)
                        .await
                    {
                        final_result = done_result;
                        break;
                    }
                }
                NextWork::Lifecycle(None) => {
                    final_result = self
                        .handle_stream_closed(false, &mut stop_rx, &mut stop_rx_closed)
                        .await;
                    break;
                }
                NextWork::Stop(Some(waiter)) => {
                    self.accept_stop_waiter(waiter);
                }
                NextWork::Stop(None) => {
                    stop_rx_closed = true;
                }
                NextWork::StopDeadline => {
                    self.stop_grace_elapsed = true;
                    self.stop_deadline = None;
                    if let Some(done_result) = self.try_finalize_stop_on_deadline().await {
                        final_result = done_result;
                        break;
                    }
                }
                NextWork::LogWake => {
                    if self.log_queue.is_flush_due(Instant::now()) {
                        self.flush_logs(false).await;
                    }
                }
            }
        }

        self.flush_logs(true).await;
        self.finish(final_result, stop_rx);
    }

    fn accept_stop_waiter(&mut self, waiter: StopWaiter) {
        self.stop_waiters.push(waiter);
        self.stop_requested = true;
        if self.stop_deadline.is_none() {
            let delay = if self.stop_grace_elapsed {
                Duration::ZERO
            } else {
                STOP_SIGNAL_GRACE
            };
            self.stop_deadline = Some(Instant::now() + delay);
        }
    }

    async fn handle_lifecycle_event(
        &mut self,
        event: LifecycleEvent,
        stop_rx: &mut mpsc::UnboundedReceiver<StopWaiter>,
        stop_rx_closed: &mut bool,
    ) -> Option<Result<()>> {
        match event {
            LifecycleEvent::BroadcastCreate(created) => {
                if !self.terminal_published {
                    self.store
                        .broadcast_room(
                            self.channel_id,
                            MessageSync::ScriptRunCreate {
                                channel_id: self.channel_id,
                                run: created,
                            },
                        )
                        .await;
                }
                None
            }
            LifecycleEvent::Status(status) => {
                self.handle_status(status, stop_rx, stop_rx_closed).await
            }
            LifecycleEvent::HttpResponse { status, headers } => {
                if let EvalInputSummary::Http { request } = &mut self.current_input {
                    request.response_status = status;
                    request.response_headers = headers;

                    if let Err(err) = self
                        .store
                        .update_input(self.eval_id, &self.current_input)
                        .await
                    {
                        warn!(
                            "failed to persist http response metadata for eval {}: {err}",
                            self.eval_id
                        );
                    }
                }
                None
            }
            LifecycleEvent::StreamClosed { saw_terminal } => Some(
                self.handle_stream_closed(saw_terminal, stop_rx, stop_rx_closed)
                    .await,
            ),
        }
    }

    async fn handle_status(
        &mut self,
        status: EvalStatus,
        stop_rx: &mut mpsc::UnboundedReceiver<StopWaiter>,
        stop_rx_closed: &mut bool,
    ) -> Option<Result<()>> {
        if !status.is_terminal() {
            if self.terminal_published {
                return None;
            }
            match self.store.update_status(self.eval_id, status.clone()).await {
                Ok(true) => {
                    self.publish_nonterminal(status).await;
                }
                Ok(false) => {}
                Err(err) => {
                    warn!(
                        "failed to persist non-terminal status {status:?} for eval {}: {err}",
                        self.eval_id
                    );
                }
            }
            return None;
        }

        self.flush_logs(true).await;

        if self.terminal_published {
            return Some(Ok(()));
        }

        if matches!(status, EvalStatus::Stopped) {
            return Some(
                self.finalize_stopped_terminal(stop_rx, stop_rx_closed)
                    .await,
            );
        }

        Some(self.persist_and_publish_terminal(status).await)
    }

    async fn handle_stream_closed(
        &mut self,
        saw_terminal: bool,
        stop_rx: &mut mpsc::UnboundedReceiver<StopWaiter>,
        stop_rx_closed: &mut bool,
    ) -> Result<()> {
        self.flush_logs(true).await;
        if saw_terminal || self.terminal_published {
            return Ok(());
        }
        if self.stop_requested {
            return self
                .finalize_stopped_terminal(stop_rx, stop_rx_closed)
                .await;
        }
        self.handle_early_stream_close().await
    }

    async fn finalize_stopped_terminal(
        &mut self,
        stop_rx: &mut mpsc::UnboundedReceiver<StopWaiter>,
        stop_rx_closed: &mut bool,
    ) -> Result<()> {
        if !self.stop_waiters.is_empty() {
            match self
                .store
                .update_status(self.eval_id, EvalStatus::Stopped)
                .await
            {
                Ok(true) => {
                    let eval = self.build_or_load_terminal_eval(EvalStatus::Stopped).await;
                    self.publish_terminal(eval).await;
                    return Ok(());
                }
                Ok(false) => {
                    if let Ok(Some(persisted)) = self.store.get_eval(self.eval_id).await
                        && persisted.status.is_terminal()
                    {
                        self.terminal_published = true;
                        publish_terminal_if_pending(&self.eval_tx, persisted);
                        return Ok(());
                    }
                }
                Err(first_err) => {
                    if let Ok(Some(persisted)) = self.store.get_eval(self.eval_id).await
                        && persisted.status.is_terminal()
                    {
                        self.terminal_published = true;
                        publish_terminal_if_pending(&self.eval_tx, persisted);
                        return Ok(());
                    }
                    reply_stop_error(&mut self.stop_waiters, first_err);
                    if !*stop_rx_closed {
                        tokio::select! {
                            waiter = stop_rx.recv() => match waiter {
                                Some(w) => self.stop_waiters.push(w),
                                None => *stop_rx_closed = true,
                            },
                            _ = sleep(TERMINAL_PERSIST_RETRY_DELAY) => {}
                        }
                    } else {
                        sleep(TERMINAL_PERSIST_RETRY_DELAY).await;
                    }
                }
            }
        }

        self.persist_and_publish_terminal(EvalStatus::Stopped).await
    }

    async fn try_finalize_stop_on_deadline(&mut self) -> Option<Result<()>> {
        self.flush_logs(true).await;
        if self.terminal_published {
            return Some(Ok(()));
        }

        match self
            .store
            .update_status(self.eval_id, EvalStatus::Stopped)
            .await
        {
            Ok(true) => {
                let eval = self.build_or_load_terminal_eval(EvalStatus::Stopped).await;
                self.publish_terminal(eval).await;
                Some(Ok(()))
            }
            Ok(false) => match self.store.get_eval(self.eval_id).await {
                Ok(Some(persisted)) if persisted.status.is_terminal() => {
                    self.terminal_published = true;
                    publish_terminal_if_pending(&self.eval_tx, persisted);
                    Some(Ok(()))
                }
                Ok(_) => {
                    let err = Error::Internal(format!(
                        "failed to confirm Stopped status for eval {} in storage",
                        self.eval_id
                    ));
                    reply_stop_error(&mut self.stop_waiters, err);
                    None
                }
                Err(err) => {
                    reply_stop_error(&mut self.stop_waiters, err);
                    None
                }
            },
            Err(err) => {
                if let Ok(Some(persisted)) = self.store.get_eval(self.eval_id).await
                    && persisted.status.is_terminal()
                {
                    self.terminal_published = true;
                    publish_terminal_if_pending(&self.eval_tx, persisted);
                    return Some(Ok(()));
                }
                reply_stop_error(&mut self.stop_waiters, err);
                None
            }
        }
    }

    async fn persist_and_publish_terminal(&mut self, status: EvalStatus) -> Result<()> {
        match persist_terminal_status(&*self.store, self.eval_id, status.clone()).await {
            TerminalPersistOutcome::Transitioned => {
                let updated_eval = self.build_or_load_terminal_eval(status).await;
                self.publish_terminal(updated_eval).await;
                Ok(())
            }
            TerminalPersistOutcome::AlreadyTerminal(Some(persisted)) => {
                self.terminal_published = true;
                publish_terminal_if_pending(&self.eval_tx, persisted);
                Ok(())
            }
            TerminalPersistOutcome::AlreadyTerminal(None) => {
                let msg = format!(
                    "failed to confirm terminal status {status:?} for eval {} in storage",
                    self.eval_id
                );
                warn!("{msg}");
                self.publish_failure(msg.clone());
                Err(Error::Internal(msg))
            }
            TerminalPersistOutcome::Failed(err) => {
                let msg = format!(
                    "failed to persist terminal status {status:?} for eval {}: {err}",
                    self.eval_id
                );
                warn!("{msg}");
                self.publish_failure(msg);
                Err(err)
            }
        }
    }

    async fn handle_early_stream_close(&mut self) -> Result<()> {
        if let Ok(Some(persisted)) = self.store.get_eval(self.eval_id).await
            && persisted.status.is_terminal()
        {
            self.terminal_published = true;
            publish_terminal_if_pending(&self.eval_tx, persisted);
            return Ok(());
        }

        match persist_terminal_status(&*self.store, self.eval_id, EvalStatus::Crashed).await {
            TerminalPersistOutcome::Transitioned => {
                self.terminal_published = true;
                let crashed_eval = self.build_or_load_terminal_eval(EvalStatus::Crashed).await;
                send_redex_stream(
                    &self.redex_txs,
                    self.redex_id,
                    RedexStreamEvent::EvalUpdate {
                        eval: Box::new(crashed_eval.clone()),
                    },
                );
                self.store
                    .broadcast_room(
                        self.channel_id,
                        MessageSync::ScriptRunUpdate {
                            channel_id: self.channel_id,
                            run: crashed_eval,
                        },
                    )
                    .await;
                let msg = format!(
                    "eval {} event stream closed before emitting a terminal status",
                    self.eval_id
                );
                warn!("{msg}");
                publish_failure_if_pending(&self.eval_tx, msg.clone());
                Err(Error::Internal(msg))
            }
            TerminalPersistOutcome::AlreadyTerminal(Some(persisted)) => {
                self.terminal_published = true;
                publish_terminal_if_pending(&self.eval_tx, persisted);
                Ok(())
            }
            TerminalPersistOutcome::AlreadyTerminal(None) => {
                let msg = format!(
                    "eval {} event stream closed without terminal status and row could not be finalized",
                    self.eval_id
                );
                warn!("{msg}");
                self.publish_failure(msg.clone());
                Err(Error::Internal(msg))
            }
            TerminalPersistOutcome::Failed(err) => {
                let msg = format!(
                    "eval {} event stream closed without terminal status and failed to persist Crashed: {err}",
                    self.eval_id
                );
                warn!("{msg}");
                self.publish_failure(msg);
                Err(err)
            }
        }
    }

    async fn build_or_load_terminal_eval(&self, status: EvalStatus) -> Eval {
        let fallback = Eval {
            id: self.eval_id,
            redex_id: self.redex_id,
            deploy_id: self.deploy_id,
            created_at: self.created_at,
            stopped_at: Some(Time::now_utc()),
            status: status.clone(),
            input: self.current_input.clone(),
        };
        load_or_build_terminal_eval(&*self.store, fallback, status).await
    }

    async fn publish_nonterminal(&self, status: EvalStatus) {
        if self.terminal_published {
            return;
        }
        let updated_eval = Eval {
            id: self.eval_id,
            redex_id: self.redex_id,
            deploy_id: self.deploy_id,
            created_at: self.created_at,
            stopped_at: None,
            status,
            input: self.current_input.clone(),
        };
        self.eval_tx.send_if_modified(|state| match state {
            EvalWatchState::Snapshot(existing) if existing.status.is_terminal() => false,
            _ => {
                *state = EvalWatchState::Snapshot(updated_eval.clone());
                true
            }
        });
        send_redex_stream(
            &self.redex_txs,
            self.redex_id,
            RedexStreamEvent::EvalUpdate {
                eval: Box::new(updated_eval.clone()),
            },
        );
        self.store
            .broadcast_room(
                self.channel_id,
                MessageSync::ScriptRunUpdate {
                    channel_id: self.channel_id,
                    run: updated_eval,
                },
            )
            .await;
    }

    async fn publish_terminal(&mut self, updated_eval: Eval) {
        self.terminal_published = true;
        self.eval_tx
            .send_replace(EvalWatchState::Snapshot(updated_eval.clone()));
        send_redex_stream(
            &self.redex_txs,
            self.redex_id,
            RedexStreamEvent::EvalUpdate {
                eval: Box::new(updated_eval.clone()),
            },
        );
        self.store
            .broadcast_room(
                self.channel_id,
                MessageSync::ScriptRunUpdate {
                    channel_id: self.channel_id,
                    run: updated_eval,
                },
            )
            .await;
    }

    fn publish_failure(&mut self, msg: String) {
        self.terminal_published = true;
        publish_failure_if_pending(&self.eval_tx, msg);
    }

    async fn flush_logs(&self, drain_all: bool) {
        loop {
            let (batch, dropped) = self.log_queue.take_batch(LOG_BATCH_SIZE);
            if dropped > 0 {
                warn!(
                    "eval {} dropped {dropped} pending log entries due to bounded log queue overflow",
                    self.eval_id
                );
            }
            if batch.is_empty() {
                break;
            }
            if let Err(err) = self.store.insert_logs(self.eval_id, &batch).await {
                warn!(
                    "failed to insert {} log entries for eval {}: {err}",
                    batch.len(),
                    self.eval_id
                );
            }
            if !drain_all {
                break;
            }
        }
    }

    fn finish(mut self, result: Result<()>, mut stop_rx: mpsc::UnboundedReceiver<StopWaiter>) {
        self.handles.remove(&self.eval_id);
        stop_rx.close();
        while let Ok(waiter) = stop_rx.try_recv() {
            self.stop_waiters.push(waiter);
        }
        match result {
            Ok(()) => {
                for waiter in self.stop_waiters.drain(..) {
                    let _ = waiter.send(Ok(()));
                }
            }
            Err(err) => {
                reply_stop_error(&mut self.stop_waiters, err);
            }
        }
    }
}

fn reply_stop_error(waiters: &mut Vec<StopWaiter>, err: Error) {
    let mut drained = mem::take(waiters).into_iter();
    if let Some(first) = drained.next() {
        let msg = err.to_string();
        let _ = first.send(Err(err));
        for rest in drained {
            let _ = rest.send(Err(Error::Internal(msg.clone())));
        }
    }
}

/// load persisted terminal eval snapshot so timestamps match storage, with in-memory fallback
pub(super) async fn load_or_build_terminal_eval(
    store: &dyn EvalStore,
    mut fallback: Eval,
    status: EvalStatus,
) -> Eval {
    if let Ok(Some(persisted)) = store.get_eval(fallback.id).await
        && persisted.status.is_terminal()
    {
        return persisted;
    }
    fallback.status = status;
    if fallback.stopped_at.is_none() {
        fallback.stopped_at = Some(Time::now_utc());
    }
    fallback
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
            sleep(TERMINAL_PERSIST_RETRY_DELAY).await;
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
