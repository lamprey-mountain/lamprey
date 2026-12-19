use std::str::FromStr;
use std::sync::OnceLock;

use opentelemetry::trace::TracerProvider;
use opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge;
use opentelemetry_otlp::{
    WithExportConfig, WithTonicConfig, tonic_types::transport::ClientTlsConfig,
};
use opentelemetry_sdk::{
    Resource, logs::SdkLoggerProvider, propagation::TraceContextPropagator,
    trace::SdkTracerProvider,
};
use prometheus::Registry;
use tracing_subscriber::{EnvFilter, Registry as SubscriberRegistry, layer::SubscriberExt};

use crate::{
    config::{Config, ConfigOtel},
    prelude::*,
};

/// providers owned by the process, kept alive until shutdown
#[must_use]
pub struct Telemetry {
    logs: Option<SdkLoggerProvider>,
    traces: Option<SdkTracerProvider>,
    metrics: opentelemetry_sdk::metrics::SdkMeterProvider,
}

impl Telemetry {
    /// flush pending exports before the async runtime exits
    pub fn shutdown(self) {
        if let Some(provider) = self.traces {
            if let Err(err) = provider.shutdown() {
                eprintln!("trace shutdown: {err}");
            }
        }
        if let Err(err) = self.metrics.shutdown() {
            eprintln!("metric shutdown: {err}");
        }
        if let Some(provider) = self.logs {
            if let Err(err) = provider.shutdown() {
                eprintln!("log shutdown: {err}");
            }
        }
    }
}

static PROVIDERS: OnceLock<Telemetry> = OnceLock::new();
static PROMETHEUS_REGISTRY: OnceLock<Registry> = OnceLock::new();

/// the prometheus registry that all opentelemetry metrics are exported to
pub fn prometheus_registry() -> Option<&'static Registry> {
    PROMETHEUS_REGISTRY.get()
}

/// setup tracing, opentelemetry, etc based on a server config
pub fn init(config: &Config) -> ServerResult<()> {
    init_with_service(config, "lamprey-backend", true)
}

/// setup tracing, opentelemetry, etc for a service without a prometheus registry
pub fn init_service(config: &Config, service_name: &'static str) -> ServerResult<()> {
    init_with_service(config, service_name, false)
}

fn init_with_service(
    config: &Config,
    service_name: &'static str,
    prometheus: bool,
) -> ServerResult<()> {
    let mut otel = config.otel.clone();
    if otel.traces.is_none() {
        otel.traces.clone_from(&config.otel_trace_endpoint);
    }
    let providers = setup(&config.rust_log, &otel, service_name, prometheus, false)?;
    let _ = PROVIDERS.set(providers);
    Ok(())
}

/// initialize a standalone service without requiring a full server config
///
/// legacy trace-only endpoints apply only in the absence of an otel section.
pub fn init_standalone(
    rust_log: &str,
    otel: Option<&ConfigOtel>,
    legacy_trace_endpoint: Option<&str>,
    service_name: &'static str,
) -> ServerResult<Telemetry> {
    let legacy = ConfigOtel {
        traces: legacy_trace_endpoint.map(str::to_owned),
        ..Default::default()
    };
    setup(
        rust_log,
        otel.unwrap_or(&legacy),
        service_name,
        false,
        otel.is_none() && legacy_trace_endpoint.is_some(),
    )
}

fn setup(
    rust_log: &str,
    otel: &ConfigOtel,
    service_name: &'static str,
    prometheus: bool,
    legacy_traces: bool,
) -> ServerResult<Telemetry> {
    let filter = EnvFilter::from_str(rust_log)?;
    let fmt_layer = tracing_subscriber::fmt::layer();

    let resource = Resource::builder().with_service_name(service_name).build();

    let mut meter_provider =
        opentelemetry_sdk::metrics::SdkMeterProvider::builder().with_resource(resource.clone());

    if prometheus {
        // prometheus is always available so /metrics does not depend on otlp being enabled
        let registry = Registry::new();
        let prometheus_exporter = opentelemetry_prometheus::exporter()
            .with_registry(registry.clone())
            .build()
            .map_err(ServerError::internal)?;
        let _ = PROMETHEUS_REGISTRY.set(registry);
        meter_provider = meter_provider.with_reader(prometheus_exporter);
    }

    if otel.enabled {
        let mut exporter_builder = opentelemetry_otlp::MetricExporter::builder()
            .with_tonic()
            .with_tls_config(ClientTlsConfig::new().with_webpki_roots());
        if let Some(endpoint) = &otel.metrics {
            exporter_builder = exporter_builder.with_endpoint(endpoint);
        }
        meter_provider = meter_provider
            .with_periodic_exporter(exporter_builder.build().map_err(ServerError::internal)?);
    }

    let metrics = meter_provider.build();
    let mut providers = Telemetry {
        metrics,
        traces: None,
        logs: None,
    };
    let telemetry_layer = if otel.enabled || legacy_traces {
        let mut exporter_builder = opentelemetry_otlp::SpanExporter::builder()
            .with_tonic()
            .with_tls_config(ClientTlsConfig::new().with_webpki_roots());
        if let Some(endpoint) = &otel.traces {
            exporter_builder = exporter_builder.with_endpoint(endpoint);
        }
        let provider = SdkTracerProvider::builder()
            .with_resource(resource.clone())
            .with_batch_exporter(exporter_builder.build().map_err(ServerError::internal)?)
            .build();
        let tracer = provider.tracer(service_name);

        providers.traces = Some(provider);
        Some(tracing_opentelemetry::layer().with_tracer(tracer))
    } else {
        None
    };

    let log_layer = if otel.enabled {
        let mut exporter_builder = opentelemetry_otlp::LogExporter::builder()
            .with_tonic()
            .with_tls_config(ClientTlsConfig::new().with_webpki_roots());
        if let Some(endpoint) = &otel.logs {
            exporter_builder = exporter_builder.with_endpoint(endpoint);
        }
        let provider = SdkLoggerProvider::builder()
            .with_resource(resource)
            .with_batch_exporter(exporter_builder.build().map_err(ServerError::internal)?)
            .build();
        let log_layer = OpenTelemetryTracingBridge::builder(&provider).build();
        providers.logs = Some(provider);
        Some(log_layer)
    } else {
        None
    };

    let subscriber = SubscriberRegistry::default()
        .with(filter)
        .with(fmt_layer)
        .with(telemetry_layer)
        .with(log_layer);
    tracing::subscriber::set_global_default(subscriber)?;
    opentelemetry::global::set_meter_provider(providers.metrics.clone());
    if let Some(provider) = &providers.traces {
        // tower uses the global propagator to extract the upstream HTTP span
        opentelemetry::global::set_text_map_propagator(TraceContextPropagator::new());
        opentelemetry::global::set_tracer_provider(provider.clone());
    }
    Ok(providers)
}
