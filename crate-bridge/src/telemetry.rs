//! bounded dimensions for bridge metrics; portal and message ids belong on spans only

use std::{future::Future, sync::LazyLock, time::Instant};

use opentelemetry::{
    KeyValue, global,
    metrics::{Counter, Histogram},
};
use tracing::Instrument;
use tracing_opentelemetry::OpenTelemetrySpanExt;

use crate::{
    bridge_old::{PortalEvent, PortalEventEnvelope, PortalHandle, ThreadId},
    platform::backfill::{BackfillOutcome, BackfillResult},
    prelude::*,
};

struct Metrics {
    routed: Counter<u64>,
    lagged: Counter<u64>,
    handler: Histogram<f64>,
    delivery: Histogram<f64>,
    queue: Histogram<f64>,
    backfill: Histogram<f64>,
    cursors: Counter<u64>,
}

static METRICS: LazyLock<Metrics> = LazyLock::new(|| {
    let meter = global::meter("lamprey-bridge");
    let duration = |name| {
        meter
            .f64_histogram(name)
            .with_unit("s")
            .with_boundaries(vec![
                0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1., 2., 5., 10., 30., 60., 300.,
            ])
            .build()
    };
    Metrics {
        routed: meter
            .u64_counter("bridge.portal.events")
            .with_description("Portal broadcasts attempted, not downstream deliveries")
            .build(),
        lagged: meter
            .u64_counter("bridge.receiver.skipped")
            .with_description("Events skipped by lagging receivers")
            .build(),
        delivery: duration("bridge.message.send.duration"),
        handler: duration("bridge.portal.handler.duration"),
        queue: duration("bridge.portal.queue.duration"),
        backfill: duration("bridge.backfill.duration"),
        cursors: meter.u64_counter("bridge.cursor.writes").build(),
    }
});

pub(crate) fn lag(platform: &'static str, receiver: &'static str, n: u64) {
    METRICS.lagged.add(
        n,
        &[
            KeyValue::new("platform", platform),
            KeyValue::new("receiver", receiver),
        ],
    );
}

pub(crate) fn cursor(platform: &'static str, success: bool) {
    METRICS.cursors.add(
        1,
        &[
            KeyValue::new("source", platform),
            KeyValue::new("success", success),
        ],
    );
}

pub(crate) async fn backfill(
    platform: &'static str,
    portal: PortalId,
    work: impl Future<Output = BackfillResult>,
) -> BackfillResult {
    let start = Instant::now();
    let span = tracing::info_span!("bridge.backfill", platform, portal_id = %portal, otel.status_code = tracing::field::Empty);
    async {
        let result = work.await;
        METRICS.backfill.record(
            start.elapsed().as_secs_f64(),
            &[
                KeyValue::new("platform", platform),
                KeyValue::new(
                    "success",
                    matches!(result, Ok(BackfillOutcome::Completed { .. })),
                ),
            ],
        );
        if result.is_err() {
            tracing::Span::current().record("otel.status_code", "ERROR");
        }
        result
    }
    .instrument(span)
    .await
}

impl PortalHandle {
    /// carry the route context across the broadcast without holding an entered span
    pub(crate) fn broadcast(
        &self,
        source: &'static str,
        event: PortalEvent,
        thread: Option<ThreadId>,
    ) {
        self.route(source, Arc::new(PortalEventEnvelope::live(event, thread)));
    }

    pub(crate) fn route(
        &self,
        source: &'static str,
        mut envelope: Arc<PortalEventEnvelope>,
    ) -> bool {
        let kind: &'static str = (&envelope.event).into();
        let backfill = envelope.backfill;
        let span = tracing::info_span!("bridge.route", portal_id = %self.id, source, kind, backfill, thread = envelope.thread.is_some());
        let _entered = span.enter();
        let event = Arc::make_mut(&mut envelope);
        event.parent = span.context();
        event.queued = Instant::now();
        let sent = self.send(envelope).is_ok();
        METRICS.routed.add(
            1,
            &[
                KeyValue::new("source", source),
                KeyValue::new("kind", kind),
                KeyValue::new("backfill", backfill),
                KeyValue::new("accepted", sent),
            ],
        );
        if !sent {
            tracing::warn!("no portal event receivers, dropping event");
        }
        sent
    }
}

impl PortalEventEnvelope {
    /// time each consumer, including ignored self-originated events
    pub(crate) async fn observe(
        &self,
        platform: &'static str,
        portal: PortalId,
        work: impl Future<Output = Result<()>>,
    ) -> Result<()> {
        let kind: &'static str = (&self.event).into();
        let span = tracing::info_span!("bridge.handle", portal_id = %portal, platform, kind, otel.status_code = tracing::field::Empty);
        let _ = span.set_parent(self.parent.clone());
        let labels = [
            KeyValue::new("platform", platform),
            KeyValue::new("kind", kind),
        ];
        METRICS
            .queue
            .record(self.queued.elapsed().as_secs_f64(), &labels);
        async {
            let start = Instant::now();
            let result = work.await;
            let [platform_label, kind_label] = labels;
            METRICS.handler.record(
                start.elapsed().as_secs_f64(),
                &[
                    platform_label,
                    kind_label,
                    KeyValue::new("success", result.is_ok()),
                ],
            );
            if result.is_err() {
                tracing::Span::current().record("otel.status_code", "ERROR");
            }
            result
        }
        .instrument(span)
        .await
    }
}

/// time the outbound create request separately from filtering and mapping writes
pub(crate) async fn send_message<T>(
    destination: &'static str,
    source_id: impl std::fmt::Display,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    let span = tracing::info_span!("bridge.message.send", destination, source_id = %source_id, otel.status_code = tracing::field::Empty);
    async {
        let start = Instant::now();
        let result = work.await;
        METRICS.delivery.record(
            start.elapsed().as_secs_f64(),
            &[
                KeyValue::new("destination", destination),
                KeyValue::new("success", result.is_ok()),
            ],
        );
        if result.is_err() {
            tracing::Span::current().record("otel.status_code", "ERROR");
        }
        result
    }
    .instrument(span)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn observations_preserve_delivery_results() {
        let id = send_message("discord", 17, async { Ok(42) }).await.unwrap();
        assert_eq!(id, 42);
        let result: Result<()> =
            send_message("lamprey", 17, async { anyhow::bail!("offline") }).await;
        assert_eq!(result.unwrap_err().to_string(), "offline");
    }

    #[tokio::test]
    async fn observations_preserve_backfill_and_handler_outcomes() {
        let id = PortalId::new();
        let event = PortalEventEnvelope::live(PortalEvent::ChannelDelete, None);
        let error = event
            .observe("discord", id, async { anyhow::bail!("retry") })
            .await;
        assert_eq!(error.unwrap_err().to_string(), "retry");
        let stale = backfill("discord", id, async { Ok(BackfillOutcome::Invalidated) }).await;
        assert!(matches!(stale, Ok(BackfillOutcome::Invalidated)));
        let fatal = backfill("lamprey", id, async { anyhow::bail!("database") }).await;
        assert_eq!(fatal.unwrap_err().to_string(), "database");
    }
}
