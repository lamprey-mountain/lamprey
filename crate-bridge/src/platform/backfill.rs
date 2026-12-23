use std::{
    collections::{BTreeSet, VecDeque},
    fmt::Display,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};

use tokio::{
    sync::broadcast::error::RecvError,
    task::{JoinError, JoinSet},
    time::{Instant, Sleep, sleep, sleep_until},
};
use tracing::{debug, error, warn};

use crate::{
    bridge_old::{BackfillSend, PortalEvent, PortalEventEnvelope, PortalHandle, PortalId},
    prelude::*,
    types::Platform,
};

const MAX_QUEUED_DELIVERY_RETRIES: usize = 64;

#[derive(Debug)]
struct CursorState<Id> {
    consumed: Id,
    retry_write_at: Option<Instant>,
    blocked_completed: Option<Id>,
    pending_live: Option<Id>,
    failed: BTreeSet<Id>,
    overflow_floor: Option<Id>,
}

/// tracks monotonic cursor persistence while deferring live writes and holding
/// the watermark behind transiently failed deliveries
pub(crate) struct CursorTracker<Id> {
    state: StdMutex<CursorState<Id>>,
}

impl<Id: Copy + Ord> CursorTracker<Id> {
    pub(crate) fn new(initial: Id) -> Self {
        Self {
            state: StdMutex::new(CursorState {
                consumed: initial,
                retry_write_at: None,
                blocked_completed: None,
                pending_live: None,
                failed: BTreeSet::new(),
                overflow_floor: None,
            }),
        }
    }

    // The portal is the only writer. A newer successful write also supersedes
    // any failed write, so retry only the latest consumed watermark.
    fn write_result(&self, success: bool, delay: Duration) {
        self.state.lock().unwrap().retry_write_at = (!success).then(|| Instant::now() + delay);
    }

    async fn next_write_retry(&self) -> Id {
        let deadline = self.state.lock().unwrap().retry_write_at;
        match deadline {
            Some(deadline) => sleep_until(deadline).await,
            None => std::future::pending().await,
        }
        self.state.lock().unwrap().consumed
    }

    /// hold the persisted cursor behind a failed delivery until retried or skipped
    pub(crate) fn record_failure(&self, id: Id) {
        let mut state = self.state.lock().unwrap();
        if id > state.consumed {
            state.failed.insert(id);
        }
    }

    /// hold the persisted cursor behind an unqueued failed delivery until backfill recovers it
    pub(crate) fn record_overflow_failure(&self, id: Id) {
        let mut state = self.state.lock().unwrap();
        if id > state.consumed && state.overflow_floor.is_none_or(|cur| id < cur) {
            state.overflow_floor = Some(id);
        }
    }

    /// clear overflow state before triggering a peer recovery backfill
    pub(crate) fn take_overflow_for_backfill(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.overflow_floor.take().is_some() {
            state.blocked_completed = None;
            state.pending_live = None;
            return true;
        }
        false
    }

    /// record a completed or skipped message id and return the new cursor to persist, if any
    pub(crate) fn record(&self, id: Id, defer: bool) -> Option<Id> {
        let mut state = self.state.lock().unwrap();
        state.failed.remove(&id);
        if defer {
            if state.pending_live.is_none_or(|cur| id > cur) {
                state.pending_live = Some(id);
            }
            return Self::flush_blocked(&mut state);
        }
        Self::record_non_deferred(&mut state, id)
    }

    /// flush any deferred live cursor once backfill completes, respecting failed barriers
    pub(crate) fn on_backfill_complete(&self) -> Option<Id> {
        let mut state = self.state.lock().unwrap();
        if let Some(pending) = state.pending_live.take() {
            return Self::record_non_deferred(&mut state, pending);
        }
        Self::flush_blocked(&mut state)
    }

    /// clear deferred cursors after receiver lag while keeping active failure barriers
    pub(crate) fn on_lag(&self) {
        let mut state = self.state.lock().unwrap();
        state.pending_live = None;
        state.blocked_completed = None;
    }

    fn barrier(state: &CursorState<Id>) -> Option<Id> {
        match (state.failed.first().copied(), state.overflow_floor) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    fn record_non_deferred(state: &mut CursorState<Id>, id: Id) -> Option<Id> {
        if let Some(barrier) = Self::barrier(state) {
            if id >= barrier {
                if state.blocked_completed.is_none_or(|cur| id > cur) {
                    state.blocked_completed = Some(id);
                }
                return None;
            }
            let mut target = id;
            if let Some(blocked) = state.blocked_completed {
                if blocked < barrier {
                    state.blocked_completed = None;
                    target = target.max(blocked);
                }
            }
            return Self::advance(&mut state.consumed, target);
        }
        let target = match state.blocked_completed.take() {
            Some(blocked) => id.max(blocked),
            None => id,
        };
        Self::advance(&mut state.consumed, target)
    }

    fn flush_blocked(state: &mut CursorState<Id>) -> Option<Id> {
        let blocked = state.blocked_completed?;
        if let Some(barrier) = Self::barrier(state) {
            if blocked >= barrier {
                return None;
            }
        }
        state.blocked_completed = None;
        Self::advance(&mut state.consumed, blocked)
    }

    fn advance(consumed: &mut Id, id: Id) -> Option<Id> {
        if id <= *consumed {
            return None;
        }
        *consumed = id;
        Some(id)
    }
}

/// platform-specific hooks for the shared portal event, backfill, and retry loop
pub(crate) trait PortalLoop: Sync {
    type PeerMessageId: Copy + Ord + Display + Send;

    fn portal_id(&self) -> PortalId;
    fn own_platform(&self) -> Platform;
    fn peer_platform(&self) -> Platform;
    fn handle(&self) -> &PortalHandle;
    fn peer_cursor(&self) -> &CursorTracker<Self::PeerMessageId>;
    fn retry_delay(&self) -> Duration;
    fn peer_create_id(&self, envelope: &PortalEventEnvelope) -> Option<Self::PeerMessageId>;
    fn is_permanent_delivery_error(&self, err: &Error, is_thread: bool) -> bool;
    fn backfill_future(&self) -> impl Future<Output = BackfillResult> + Send + 'static;
    fn handle_event(
        &self,
        envelope: &PortalEventEnvelope,
    ) -> impl Future<Output = Result<()>> + Send;
    fn persist_peer_cursor(
        &self,
        last_id: Self::PeerMessageId,
    ) -> impl Future<Output = bool> + Send;
}

async fn write_cursor<P: PortalLoop>(portal: &P, last_id: P::PeerMessageId) {
    let success = portal.persist_peer_cursor(last_id).await;
    portal
        .peer_cursor()
        .write_result(success, portal.retry_delay());
}

/// persist a peer message cursor or defer it while peer backfill is active
pub(crate) async fn update_peer_cursor<P: PortalLoop>(
    portal: &P,
    last_id: P::PeerMessageId,
    envelope: &PortalEventEnvelope,
) {
    let peer = portal.peer_platform();
    let defer = !envelope.is_valid_backfill(portal.handle(), peer)
        && portal.handle().is_backfill_active(peer);
    if let Some(last_id) = portal.peer_cursor().record(last_id, defer) {
        write_cursor(portal, last_id).await;
    }
}

/// run the shared portal event, backfill, cursor, and delivery-retry loop
pub(crate) async fn run_portal_loop<P: PortalLoop>(portal: &P) -> Result<()> {
    let own = portal.own_platform();
    let peer = portal.peer_platform();
    let handle = portal.handle();
    let mut events = handle.subscribe();
    let mut backfill = BackfillRunner::new(portal.portal_id(), own, portal.retry_delay());
    let mut delivery_retrier = DeliveryRetrier::new(portal.retry_delay());
    handle.ensure_backfill_active(own);
    backfill.spawn(|| portal.backfill_future());

    loop {
        tokio::select! {
            envelope = events.recv() => {
                let envelope = match envelope {
                    Ok(e) => e,
                    Err(RecvError::Lagged(n)) => {
                        crate::telemetry::lag(own.label(), "portal", n);
                        warn!(
                            portal_id = %portal.portal_id(),
                            platform = %own,
                            n,
                            "portal event receiver lagged, fetching missing messages",
                        );
                        portal.peer_cursor().on_lag();
                        handle.invalidate_backfill_on_lag(peer);
                        continue;
                    }
                    Err(RecvError::Closed) => break,
                };

                match envelope.event {
                    PortalEvent::Backfill(_) => continue,
                    PortalEvent::BackfillComplete(platform, epoch) => {
                        if platform == peer && handle.complete_backfill(peer, epoch) {
                            if let Some(last_id) = portal.peer_cursor().on_backfill_complete() {
                                write_cursor(portal, last_id).await;
                            }
                        }
                        continue;
                    }
                    _ => {}
                }

                if envelope.backfill
                    && portal.peer_create_id(&envelope).is_some()
                    && !envelope.is_valid_backfill(handle, peer)
                {
                    continue;
                }

                deliver_event(portal, envelope, &mut delivery_retrier, false).await;
            }
            last_id = portal.peer_cursor().next_write_retry() => {
                write_cursor(portal, last_id).await;
            }
            () = delivery_retrier.next_ready(), if delivery_retrier.is_active() => {
                if let Some((_id, envelope)) = delivery_retrier.pop_next() {
                    deliver_event(portal, envelope, &mut delivery_retrier, true).await;
                }
            }
            () = handle.wait_for_backfill_request(own), if !backfill.is_active() => {
                backfill.spawn(|| portal.backfill_future());
            }
            step = backfill.next_step(), if backfill.is_active() => {
                backfill.handle_step(handle, step, || portal.backfill_future());
            }
        }
    }

    Ok(())
}

async fn deliver_event<P: PortalLoop>(
    portal: &P,
    envelope: Arc<PortalEventEnvelope>,
    delivery_retrier: &mut DeliveryRetrier<P::PeerMessageId>,
    from_retry: bool,
) {
    let peer = portal.peer_platform();
    let msg_id = portal.peer_create_id(&envelope);
    let result = envelope
        .observe(
            portal.own_platform().label(),
            portal.portal_id(),
            portal.handle_event(&envelope),
        )
        .await;
    let skipped = delivery_retrier.record_result(
        portal.portal_id(),
        peer,
        portal.handle(),
        portal.peer_cursor(),
        msg_id,
        envelope,
        result,
        from_retry,
        |err, is_thread| portal.is_permanent_delivery_error(err, is_thread),
    );
    if let Some((id, envelope)) = skipped {
        update_peer_cursor(portal, id, &envelope).await;
        delivery_retrier.check_overflow_recovery(peer, portal.handle(), portal.peer_cursor());
    }
}

/// queues transiently failed message creates for bounded periodic retry
struct DeliveryRetrier<Id> {
    retry_delay: Duration,
    pending: VecDeque<(Id, Arc<PortalEventEnvelope>)>,
    retry_sleep: Option<Pin<Box<Sleep>>>,
}

/// return whether an http delivery status is a permanent per-message rejection
pub(crate) fn is_permanent_http_status(status: u16, is_thread: bool) -> bool {
    matches!(status, 400 | 413 | 422) || (status == 404 && is_thread)
}

/// send one backfilled event for an epoch, returning an early stop outcome if interrupted
pub(crate) async fn emit_backfill_event(
    handle: &PortalHandle,
    platform: Platform,
    covered_epoch: u64,
    event: PortalEvent,
) -> Option<BackfillOutcome> {
    let envelope = Arc::new(PortalEventEnvelope::backfill_for_epoch(
        event,
        covered_epoch,
    ));
    match handle
        .send_backfill_for_epoch(platform, covered_epoch, envelope)
        .await
    {
        BackfillSend::Sent => None,
        BackfillSend::Invalidated => {
            debug!(%platform, covered_epoch, "backfill invalidated by lag, restarting");
            Some(BackfillOutcome::Invalidated)
        }
        BackfillSend::Closed => {
            debug!(%platform, "portal closed during backfill, stopping");
            Some(BackfillOutcome::Closed)
        }
    }
}

/// mark a backfill epoch produced and emit its completion marker
pub(crate) async fn finish_backfill(
    handle: &PortalHandle,
    platform: Platform,
    covered_epoch: u64,
) -> BackfillResult {
    if !handle.is_backfill_epoch_valid(platform, covered_epoch) {
        return Ok(BackfillOutcome::Invalidated);
    }
    handle.mark_backfill_produced(platform, covered_epoch);
    let complete = PortalEvent::BackfillComplete(platform, covered_epoch);
    if let Some(early) = emit_backfill_event(handle, platform, covered_epoch, complete).await {
        return Ok(early);
    }
    Ok(BackfillOutcome::Completed { covered_epoch })
}

impl<Id: Copy + Ord + Display> DeliveryRetrier<Id> {
    pub(crate) fn new(retry_delay: Duration) -> Self {
        Self {
            retry_delay,
            pending: VecDeque::new(),
            retry_sleep: None,
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.retry_sleep.is_some()
    }

    pub(crate) async fn next_ready(&mut self) {
        self.retry_sleep.as_mut().unwrap().await;
    }

    /// rotate failures to the back so one broken message cannot starve the rest
    pub(crate) fn pop_next(&mut self) -> Option<(Id, Arc<PortalEventEnvelope>)> {
        self.retry_sleep = None;
        self.pending.pop_front()
    }

    /// coordinate a delivery attempt outcome with cursor barriers, retries, and overflow
    ///
    /// returns `Some((id, envelope))` when a permanent rejection should advance the cursor
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_result(
        &mut self,
        portal_id: PortalId,
        peer_platform: Platform,
        handle: &PortalHandle,
        cursor: &CursorTracker<Id>,
        msg_id: Option<Id>,
        envelope: Arc<PortalEventEnvelope>,
        result: Result<()>,
        from_retry: bool,
        is_permanent: impl FnOnce(&Error, bool) -> bool,
    ) -> Option<(Id, Arc<PortalEventEnvelope>)> {
        match result {
            Ok(()) => {
                if let Some(id) = msg_id {
                    self.remove(&id);
                    if from_retry {
                        self.on_retry_succeeded();
                    }
                    self.check_overflow_recovery(peer_platform, handle, cursor);
                }
                None
            }
            Err(err) => {
                let Some(id) = msg_id else {
                    let kind: &'static str = (&envelope.event).into();
                    error!(%portal_id, platform = %peer_platform, kind, "portal handler failed");
                    return None;
                };

                if is_permanent(&err, envelope.thread.is_some()) {
                    warn!(
                        %portal_id,
                        platform = %peer_platform,
                        message_id = %id,
                        "skipping unbridgeable message",
                    );
                    self.remove(&id);
                    if from_retry {
                        self.on_retry_succeeded();
                    }
                    return Some((id, envelope));
                }

                error!(
                    %portal_id,
                    platform = %peer_platform,
                    message_id = %id,
                    error = ?err,
                    "failed to forward message, holding cursor for retry",
                );
                if from_retry {
                    cursor.record_failure(id);
                    self.on_retry_failed(id, envelope);
                } else if self.enqueue(id, envelope) {
                    cursor.record_failure(id);
                } else {
                    cursor.record_overflow_failure(id);
                }
                None
            }
        }
    }

    /// trigger a peer recovery backfill once queued retries drain after overflow
    pub(crate) fn check_overflow_recovery(
        &self,
        peer_platform: Platform,
        handle: &PortalHandle,
        cursor: &CursorTracker<Id>,
    ) {
        if self.pending.is_empty() && cursor.take_overflow_for_backfill() {
            handle.invalidate_backfill_on_lag(peer_platform);
        }
    }

    fn enqueue(&mut self, id: Id, envelope: Arc<PortalEventEnvelope>) -> bool {
        if let Some((_, queued)) = self.pending.iter_mut().find(|(key, _)| *key == id) {
            *queued = envelope;
            return true;
        }
        if self.pending.len() >= MAX_QUEUED_DELIVERY_RETRIES {
            return false;
        }
        self.pending.push_back((id, envelope));
        if self.retry_sleep.is_none() {
            self.retry_sleep = Some(Box::pin(sleep(self.retry_delay)));
        }
        true
    }

    fn remove(&mut self, id: &Id) {
        self.pending.retain(|(key, _)| key != id);
        if self.pending.is_empty() {
            self.retry_sleep = None;
        }
    }

    fn on_retry_succeeded(&mut self) {
        if !self.pending.is_empty() && self.retry_sleep.is_none() {
            self.retry_sleep = Some(Box::pin(sleep(Duration::ZERO)));
        }
    }

    fn on_retry_failed(&mut self, id: Id, envelope: Arc<PortalEventEnvelope>) {
        self.pending.push_back((id, envelope));
        self.retry_sleep = Some(Box::pin(sleep(self.retry_delay)));
    }
}

#[derive(Debug)]
pub(crate) enum BackfillOutcome {
    Completed { covered_epoch: u64 },
    Invalidated,
    Closed,
}

pub(crate) type BackfillResult = Result<BackfillOutcome>;

pub(crate) enum BackfillStep {
    TaskDone(CoreResult<BackfillResult, JoinError>),
    RetryReady,
}

/// coordinates non-blocking portal backfills, coalescing, and retry backoff
///
/// every spawned pass reads the persisted consumed cursor from the database so
/// retries and lag recovery never skip messages lost before consumption
pub(crate) struct BackfillRunner {
    portal_id: PortalId,
    platform: Platform,
    retry_delay: Duration,
    tasks: JoinSet<BackfillResult>,
    retry_sleep: Option<Pin<Box<Sleep>>>,
}

impl BackfillRunner {
    pub(crate) fn new(portal_id: PortalId, platform: Platform, retry_delay: Duration) -> Self {
        Self {
            portal_id,
            platform,
            retry_delay,
            tasks: JoinSet::new(),
            retry_sleep: None,
        }
    }

    pub(crate) fn spawn<F>(&mut self, make_fut: impl FnOnce() -> F)
    where
        F: Future<Output = BackfillResult> + Send + 'static,
    {
        self.tasks.spawn(crate::telemetry::backfill(
            self.platform.label(),
            self.portal_id,
            make_fut(),
        ));
    }

    pub(crate) fn is_active(&self) -> bool {
        !self.tasks.is_empty() || self.retry_sleep.is_some()
    }

    pub(crate) async fn next_step(&mut self) -> BackfillStep {
        tokio::select! {
            Some(result) = self.tasks.join_next(), if !self.tasks.is_empty() => {
                BackfillStep::TaskDone(result)
            }
            () = async {
                self.retry_sleep.as_mut().unwrap().await;
            }, if self.retry_sleep.is_some() => {
                BackfillStep::RetryReady
            }
        }
    }

    /// process a finished backfill task or fired retry timer
    pub(crate) fn handle_step<F>(
        &mut self,
        handle: &PortalHandle,
        step: BackfillStep,
        make_fut: impl FnOnce() -> F,
    ) where
        F: Future<Output = BackfillResult> + Send + 'static,
    {
        match step {
            BackfillStep::TaskDone(result) => self.on_task_done(handle, result, make_fut),
            BackfillStep::RetryReady => {
                self.retry_sleep = None;
                self.spawn(make_fut);
            }
        }
    }

    fn on_task_done<F>(
        &mut self,
        handle: &PortalHandle,
        result: CoreResult<BackfillResult, JoinError>,
        make_fut: impl FnOnce() -> F,
    ) where
        F: Future<Output = BackfillResult> + Send + 'static,
    {
        match result {
            Ok(Ok(BackfillOutcome::Completed { covered_epoch })) => {
                if handle.backfill_epoch(self.platform) > covered_epoch {
                    self.spawn(make_fut);
                }
            }
            Ok(Ok(BackfillOutcome::Invalidated)) => {
                self.spawn(make_fut);
            }
            Ok(Ok(BackfillOutcome::Closed)) => {}
            Ok(Err(err)) => {
                warn!(
                    portal_id = %self.portal_id,
                    platform = %self.platform,
                    "portal backfill failed: {err:#}",
                );
                self.retry_sleep = Some(Box::pin(sleep(self.retry_delay)));
            }
            Err(err) => {
                if !err.is_cancelled() {
                    warn!(
                        portal_id = %self.portal_id,
                        platform = %self.platform,
                        "portal backfill task panicked: {err:?}",
                    );
                    self.retry_sleep = Some(Box::pin(sleep(self.retry_delay)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;

    use anyhow::anyhow;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use tokio::sync::mpsc;

    use super::*;
    use crate::bridge_old::{BridgeHandle, PortalEvent, PortalEventEnvelope};
    use crate::database::SqliteDatabase;

    async fn test_handle() -> PortalHandle {
        let options = SqliteConnectOptions::from_str("sqlite::memory:")
            .unwrap()
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        let db = Arc::new(SqliteDatabase::new(pool));
        let (cmd_tx, _cmd_rx) = mpsc::channel(8);
        let bridge = BridgeHandle::new(db, cmd_tx);
        bridge.create_portal_handle(PortalId::new())
    }

    #[tokio::test]
    async fn runner_handles_errors_panics_invalidation_and_follow_up_epochs() {
        let handle = test_handle().await;
        let _rx = handle.subscribe();
        let mut runner =
            BackfillRunner::new(handle.id, Platform::Discord, Duration::from_millis(15));
        let seen_epochs = Arc::new(Mutex::new(Vec::new()));
        let attempt = Arc::new(AtomicUsize::new(0));

        let make_fut = || {
            let seen_epochs = seen_epochs.clone();
            let attempt = attempt.clone();
            let handle = handle.clone();
            async move {
                let epoch = handle.backfill_epoch(Platform::Discord);
                seen_epochs.lock().unwrap().push(epoch);
                match attempt.fetch_add(1, Ordering::SeqCst) {
                    // 1: fail transiently -> retry after delay
                    0 => Err(anyhow!("transient http error")),
                    // 2: panic after retry delay -> retry after delay
                    1 => panic!("simulated backfill panic"),
                    // 3: invalidated mid-pass by consumer lag -> restart immediately
                    2 => {
                        handle.invalidate_backfill_on_lag(Platform::Discord);
                        assert!(!handle.is_backfill_epoch_valid(Platform::Discord, epoch));
                        Ok(BackfillOutcome::Invalidated)
                    }
                    // 4: complete after reconnect bumps epoch -> follow-up pass runs immediately
                    3 => {
                        let _ = handle.send(Arc::new(PortalEventEnvelope::live(
                            PortalEvent::Backfill(Platform::Discord),
                            None,
                        )));
                        Ok(BackfillOutcome::Completed {
                            covered_epoch: epoch,
                        })
                    }
                    // 5: follow-up pass finishes cleanly -> runner becomes idle
                    _ => Ok(BackfillOutcome::Completed {
                        covered_epoch: epoch,
                    }),
                }
            }
        };

        runner.spawn(make_fut);

        // pass 1 fails -> arms retry timer
        let step = runner.next_step().await;
        runner.handle_step(&handle, step, make_fut);
        assert!(runner.retry_sleep.is_some());

        // reconnect trigger during backoff bumps epoch without spawning a duplicate task
        let _ = handle.send(Arc::new(PortalEventEnvelope::live(
            PortalEvent::Backfill(Platform::Discord),
            None,
        )));
        assert!(runner.tasks.is_empty());
        assert!(runner.is_active());

        // retry timer fires -> spawns pass 2 (panics)
        let step = runner.next_step().await;
        assert!(matches!(step, BackfillStep::RetryReady));
        runner.handle_step(&handle, step, make_fut);

        // pass 2 panics -> arms retry timer again
        let step = runner.next_step().await;
        runner.handle_step(&handle, step, make_fut);
        assert!(runner.retry_sleep.is_some());

        // retry timer fires -> spawns pass 3 (invalidated -> immediately spawns pass 4)
        let step = runner.next_step().await;
        assert!(matches!(step, BackfillStep::RetryReady));
        runner.handle_step(&handle, step, make_fut);
        let step = runner.next_step().await;
        runner.handle_step(&handle, step, make_fut);
        assert!(runner.retry_sleep.is_none());

        // pass 4 completes with newer epoch -> immediately spawns pass 5
        let step = runner.next_step().await;
        runner.handle_step(&handle, step, make_fut);
        assert!(runner.retry_sleep.is_none());

        // pass 5 completes cleanly -> runner becomes idle
        let step = runner.next_step().await;
        runner.handle_step(&handle, step, make_fut);
        assert!(!runner.is_active());
        assert_eq!(*seen_epochs.lock().unwrap(), vec![1, 2, 2, 3, 4]);
    }

    #[tokio::test]
    async fn a_broken_message_cannot_starve_other_retries() {
        let event = Arc::new(PortalEventEnvelope::live(PortalEvent::ChannelDelete, None));
        let mut queue = DeliveryRetrier::new(Duration::ZERO);
        assert!(queue.enqueue(1, event.clone()));
        assert!(queue.enqueue(2, event.clone()));
        assert!(queue.enqueue(1, event.clone()));
        let (id, failed) = queue.pop_next().unwrap();
        assert_eq!(id, 1);
        queue.on_retry_failed(id, failed);
        assert_eq!(queue.pop_next().unwrap().0, 2);
        assert_eq!(queue.pop_next().unwrap().0, 1);
        assert!(queue.pop_next().is_none());
    }

    #[tokio::test]
    async fn failed_cursor_writes_retry_without_redelivery_or_passing_a_barrier() {
        let tracker = CursorTracker::new(0u64);
        assert_eq!(tracker.record(1, false), Some(1));
        tracker.write_result(false, Duration::ZERO);
        tracker.record_failure(2);
        assert_eq!(tracker.record(3, false), None);
        assert_eq!(tracker.next_write_retry().await, 1);
        tracker.write_result(false, Duration::ZERO);
        assert_eq!(tracker.record(2, false), Some(3));
        tracker.write_result(true, Duration::ZERO);
        assert!(tracker.state.lock().unwrap().retry_write_at.is_none());
    }

    #[test]
    fn cursor_tracker_defers_flushes_and_clears_on_lag() {
        let tracker = CursorTracker::new(10u64);

        // live updates during backfill are deferred, keeping only the max
        assert_eq!(tracker.record(50, true), None);
        assert_eq!(tracker.record(30, true), None);
        assert_eq!(tracker.record(80, true), None);

        // backfill updates persist monotonically without jumping to deferred live id
        assert_eq!(tracker.record(5, false), None);
        assert_eq!(tracker.record(20, false), Some(20));
        assert_eq!(tracker.record(20, false), None);

        // completing backfill flushes the deferred max live id
        assert_eq!(tracker.on_backfill_complete(), Some(80));
        assert_eq!(tracker.on_backfill_complete(), None);

        // lag clears pending live updates so stale watermarks are not flushed
        assert_eq!(tracker.record(120, true), None);
        tracker.on_lag();
        assert_eq!(tracker.on_backfill_complete(), None);

        // backfill advancing past deferred id prevents flushing an older id
        assert_eq!(tracker.record(100, true), None);
        assert_eq!(tracker.record(150, false), Some(150));
        assert_eq!(tracker.on_backfill_complete(), None);
    }

    #[test]
    fn cursor_tracker_holds_watermark_behind_failed_deliveries() {
        let tracker = CursorTracker::new(100u64);

        // 101 fails; 102 and 103 succeed but must not advance persisted cursor
        tracker.record_failure(101);
        assert_eq!(tracker.record(102, false), None);
        assert_eq!(tracker.record(103, false), None);

        // live 500 deferred during backfill; backfill completion must still respect 101
        assert_eq!(tracker.record(500, true), None);
        assert_eq!(tracker.on_backfill_complete(), None);

        // once 101 succeeds, watermark jumps straight to 500
        assert_eq!(tracker.record(101, false), Some(500));

        // multiple failures (601 and 605): resolving 601 advances only to 601, not past 605
        tracker.record_failure(601);
        tracker.record_failure(605);
        assert_eq!(tracker.record(606, false), None);
        assert_eq!(tracker.record(601, false), Some(601));
        assert_eq!(tracker.record(604, false), Some(604));
        assert_eq!(tracker.record(605, false), Some(606));

        // overflow floor holds watermark until cleared for recovery backfill
        tracker.record_overflow_failure(700);
        assert_eq!(tracker.record(705, false), None);
        assert_eq!(tracker.record(699, false), Some(699));
        assert!(tracker.take_overflow_for_backfill());
        assert!(!tracker.take_overflow_for_backfill());
        // blocked 705 was cleared with overflow so recovery backfill controls persistence
        assert_eq!(tracker.on_backfill_complete(), None);
    }
}
