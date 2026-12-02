use core::fmt;
use std::{
    collections::{HashMap, HashSet},
    fmt::Display,
    net::{IpAddr, Ipv4Addr},
    path::PathBuf,
};

use http::HeaderValue;
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use strum::EnumIter;
use url::{Host, Url};

use crate::prelude::*;
use crate::{
    config::{limits::Limits, secret::Secret},
    types::health::HealthcheckIssue,
};

use lamprey::v1::types::federation::Hostname;
use lamprey::v1::types::redex::EvalLimits;

mod internal;
mod limits;
mod ratelimit;
mod secret;

// TEMP: reexport
pub use internal::*;
pub use ratelimit::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub rust_log: String,
    pub database_url: String,

    /// public api url
    pub api_url: Url,

    /// public url where media is served from
    pub cdn_url: Url,

    /// public url for the web ui
    pub html_url: Url,

    /// deprecated: use `federation.hostname`
    #[doc(hidden)]
    #[serde(default)]
    pub hostname: Option<String>,

    /// federation configuration
    #[serde(default)]
    pub federation: ConfigFederation,

    /// for media/file uploads
    #[serde(alias = "s3")]
    pub blobs: ConfigBlobs,

    pub oauth_provider: HashMap<String, ConfigOauthProvider>,

    /// configuration for lamprey acting as an oauth authorization server
    #[serde(default)]
    pub oauth_server: ConfigOauthServer,

    #[serde(default)]
    pub otel: ConfigOtel,

    /// deprecated: use `otel.traces`
    #[serde(default)]
    pub otel_trace_endpoint: Option<String>,

    // TODO: make optional
    #[serde(default)]
    pub http: ConfigHttp,

    // TODO: make optional
    pub smtp: ConfigSmtp,

    #[serde(default)]
    pub url_preview: ConfigUrlPreview,

    #[serde(default = "default_max_user_emails")]
    pub max_user_emails: usize,

    #[serde(default = "default_email_queue_workers")]
    pub email_queue_workers: usize,

    #[serde(default = "default_require_server_invite")]
    pub require_server_invite: bool,

    #[serde(default = "default_listen")]
    pub listen: Vec<ListenConfig>,

    pub webtransport: Option<WebtransportConfig>,

    /// whether to enable admin tokens
    ///
    /// this stores a token in the database that allows full access to the
    /// server. this must be enabled to use the cli interface.
    #[serde(default = "default_true")]
    pub enable_admin_token: bool,

    /// configuration for nats
    ///
    /// if None, use in memory channels for events
    pub nats: Option<ConfigNats>,

    /// static admin token override
    pub admin_token: Option<String>,

    #[serde(default)]
    pub media: ConfigMedia,

    /// voice config, if None disables voice
    pub voice: Option<ConfigVoice>,

    #[serde(default)]
    pub scripts: ConfigScripts,

    /// experimental features to enable
    #[serde(default)]
    pub experiments: ConfigExperiments,

    #[serde(default)]
    pub search: ConfigSearch,

    /// path to maxmind geolocation database
    ///
    /// eg. `GeoLite2-Country.mmdb`
    pub mmdb_path: Option<PathBuf>,

    #[serde(default)]
    pub ui: ConfigUi,

    #[serde(default)]
    pub limits: Limits,

    #[serde(default)]
    pub ratelimit: ConfigRatelimit,

    #[serde(default)]
    pub moderation: ConfigModeration,
}

fn default_require_server_invite() -> bool {
    true
}

fn default_true() -> bool {
    true
}

fn default_max_user_emails() -> usize {
    50
}

fn default_email_queue_workers() -> usize {
    5
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConfigBlobs {
    S3(ConfigS3),
    Fs(ConfigFs),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigFs {
    pub data_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigS3 {
    pub bucket: String,
    pub endpoint: Url,
    pub region: String,
    pub access_key_id: String,
    pub secret_access_key: Secret,
    // /// alternative host instead of going though the reverse proxy
    // pub local_endpoint: Option<Url>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigOauthProvider {
    pub kind: ConfigOauthProviderKind,
    pub client_id: String,
    pub client_secret: Secret,
    pub authorization_url: String,
    pub token_url: String,
    pub revocation_url: String,

    /// space-separated scopes to request during authorization
    ///
    /// defaults to the recommended scopes of [`ConfigOauthProviderKind`]
    #[serde(default)]
    pub scope: Option<String>,

    /// openid connect userinfo endpoint
    ///
    /// required when `kind = "oidc"`
    #[serde(default)]
    pub userinfo_url: Option<String>,

    /// automatically mark users as registered if they create an account or link their account with this provider
    #[serde(default)]
    pub autoregister: bool,
}

/// configuration for lamprey's own oauth authorization server
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigOauthServer {
    /// allow unauthenticated dynamic client registration (RFC 7591)
    #[serde(default = "default_true")]
    pub dynamic_registration: bool,

    /// require this bearer token for dynamic client registration
    ///
    /// if unset, registration is open to anyone
    pub registration_token: Option<Secret>,
}

impl Default for ConfigOauthServer {
    fn default() -> Self {
        Self {
            dynamic_registration: true,
            registration_token: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigOauthProviderKind {
    Discord,
    Github,

    /// generic openid connect provider
    Oidc,
}

impl ConfigOauthProvider {
    /// the scopes to request during authorization
    pub fn scope(&self) -> &str {
        self.scope
            .as_deref()
            .unwrap_or_else(|| self.kind.default_scope())
    }
}

impl ConfigOauthProviderKind {
    /// scopes to request when the provider config does not specify any
    pub fn default_scope(self) -> &'static str {
        match self {
            Self::Discord => "identify", // should i include email?
            Self::Github => "read:user user:email",
            Self::Oidc => "openid profile email",
        }
    }
}

// TODO: remove
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConfigUrlPreview {
    // does this need anything?
}

/// federation configuration
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ConfigFederation {
    /// whether to enable federation
    #[serde(default)]
    pub enabled: bool,

    /// public hostname for federation
    pub hostname: Option<String>,
}

/// open telemetry export configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigOtel {
    /// whether to export telemetry
    ///
    /// when enabled, endpoints not set in the config fall back to the standard
    /// `OTEL_EXPORTER_OTLP_*_ENDPOINT` environment variables. if no endpoint is
    /// set at all, the exporter's default endpoint is used.
    #[serde(default)]
    pub enabled: bool,

    /// otlp endpoint for logs
    #[serde(default = "default_otel_logs_endpoint")]
    pub logs: Option<String>,

    /// otlp endpoint for traces
    #[serde(default = "default_otel_traces_endpoint")]
    pub traces: Option<String>,

    /// otlp endpoint for metrics
    #[serde(default = "default_otel_metrics_endpoint")]
    pub metrics: Option<String>,
}

impl Default for ConfigOtel {
    fn default() -> Self {
        Self {
            enabled: false,
            logs: default_otel_logs_endpoint(),
            traces: default_otel_traces_endpoint(),
            metrics: default_otel_metrics_endpoint(),
        }
    }
}

fn default_otel_logs_endpoint() -> Option<String> {
    otel_endpoint_from_env("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT")
}

fn default_otel_traces_endpoint() -> Option<String> {
    otel_endpoint_from_env("OTEL_EXPORTER_OTLP_TRACES_ENDPOINT")
}

fn default_otel_metrics_endpoint() -> Option<String> {
    otel_endpoint_from_env("OTEL_EXPORTER_OTLP_METRICS_ENDPOINT")
}

fn otel_endpoint_from_env(specific: &str) -> Option<String> {
    std::env::var(specific)
        .ok()
        .or_else(|| std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok())
        .filter(|endpoint| !endpoint.is_empty())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigHttp {
    /// contact information for webmasters; gner
    pub contact: Option<String>,

    /// override the user agent string
    pub user_agent: Option<String>,

    /// deny access to these ip addresses

    #[serde(default = "default_deny_list")]
    pub deny: Vec<IpNet>,

    /// the maximum number of parallel requests
    #[serde(default = "default_max_parallel_jobs")]
    pub max_parallel_jobs: usize,
}

impl ConfigHttp {
    /// check whether an ip address falls in the deny list
    ///
    /// ipv4-mapped ipv6 addresses (e.g. `::ffff:127.0.0.1`) are also checked
    /// against ipv4 entries in `deny`.
    pub fn is_ip_denied(&self, ip: IpAddr) -> bool {
        if self.deny.iter().any(|net| net.contains(&ip)) {
            return true;
        }
        if let IpAddr::V6(v6) = ip {
            if let Some(v4) = v6.to_ipv4_mapped() {
                let mapped = IpAddr::V4(v4);
                return self.deny.iter().any(|net| net.contains(&mapped));
            }
        }
        false
    }

    /// check whether a url's literal ip host falls in the deny list
    pub fn is_url_host_denied(&self, url: &Url) -> bool {
        match url.host() {
            Some(Host::Ipv4(ip)) => self.is_ip_denied(IpAddr::V4(ip)),
            Some(Host::Ipv6(ip)) => self.is_ip_denied(IpAddr::V6(ip)),
            Some(Host::Domain(host)) => {
                let stripped = host
                    .strip_prefix('[')
                    .and_then(|h| h.strip_suffix(']'))
                    .unwrap_or(host);
                stripped
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| self.is_ip_denied(ip))
            }
            None => false,
        }
    }
}

impl Default for ConfigHttp {
    fn default() -> Self {
        Self {
            contact: None,
            user_agent: None,
            deny: default_deny_list(),
            max_parallel_jobs: default_max_parallel_jobs(),
        }
    }
}

fn default_deny_list() -> Vec<IpNet> {
    vec![
        "0.0.0.0/8"
            .parse()
            .expect("Invalid default IPv4 unspecified range"),
        "127.0.0.1/8"
            .parse()
            .expect("Invalid default IPv4 loopback"),
        "10.0.0.0/8".parse().expect("Invalid default RFC1918 range"),
        "172.16.0.0/12"
            .parse()
            .expect("Invalid default RFC1918 range"),
        "192.168.0.0/16"
            .parse()
            .expect("Invalid default RFC1918 range"),
        "100.64.0.0/10"
            .parse()
            .expect("Invalid default CGNAT range"),
        "169.254.0.0/16"
            .parse()
            .expect("Invalid default link-local range"),
        "::/128".parse().expect("Invalid default IPv6 unspecified"),
        "::1/128".parse().expect("Invalid default IPv6 loopback"),
        "fe80::/10"
            .parse()
            .expect("Invalid default IPv6 link-local"),
        "fc00::/7".parse().expect("Invalid default IPv6 ULA range"),
    ]
}

fn default_max_parallel_jobs() -> usize {
    8
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigSmtp {
    pub username: String,
    pub password: Secret,
    pub host: String,
    pub from: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigScripts {
    /// whether to enable the script system
    pub enabled: bool,

    /// the domain suffix for http handlers
    ///
    /// setting to `example.com` will cause `random-id-here.example.com` domains to be handed to http scripts
    pub suffix: Option<String>,

    /// default limits for scripts
    #[serde(default = "EvalLimits::strict")]
    pub limits: EvalLimits,
}

/// config for the media server
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigMedia {
    #[serde(default = "default_cache_media")]
    pub cache_media: u64,

    #[serde(default = "default_cache_emoji")]
    pub cache_emoji: u64,

    #[serde(
        default = "default_thumb_sizes",
        deserialize_with = "deserialize_sorted"
    )]
    pub thumb_sizes: Vec<u32>,

    /// the maximum size of media in bytes (default 8MiB)
    #[serde(default = "default_max_media_size")]
    pub max_size: u64,

    /// media scanners
    #[serde(default)]
    pub scanners: Vec<ConfigMediaScanner>,
}

fn default_cache_media() -> u64 {
    10_000
}

fn default_cache_emoji() -> u64 {
    1_000_000
}

fn default_thumb_sizes() -> Vec<u32> {
    vec![64, 320, 640]
}

fn default_max_media_size() -> u64 {
    8 * 1024 * 1024 // 8 MiB
}

// TODO: dedupliate with crate-common/src/v1/types/util.rs
fn deserialize_sorted<'de, D, T>(deserializer: D) -> core::result::Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Ord,
{
    Vec::<T>::deserialize(deserializer).map(|mut v| {
        v.sort();
        v
    })
}

impl Default for ConfigMedia {
    fn default() -> Self {
        ConfigMedia {
            cache_media: default_cache_media(),
            cache_emoji: default_cache_emoji(),
            thumb_sizes: default_thumb_sizes(),
            max_size: default_max_media_size(),
            scanners: Vec::new(),
        }
    }
}

/// config for the voice server
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigVoice {
    /// the token for the voice servers to connect via
    pub token: Secret,

    /// override the ipv4 address to listen on
    pub host_ipv4: Option<String>,

    /// override the ipv6 address to listen on
    pub host_ipv6: Option<String>,

    /// the number of worker threads to spawn
    ///
    /// defaults to the number of cpu cores
    pub workers: Option<u8>,

    /// how often str0m emits peer statistics, in seconds
    ///
    /// 0 disables statistics collection. defaults to 5 seconds
    #[serde(default = "default_voice_stats_interval_secs")]
    pub stats_interval_secs: u64,

    /// the first udp port in the rtp media range
    ///
    /// each shard binds one port from this range
    #[serde(default = "default_rtp_port_min")]
    pub rtp_port_min: u16,

    /// the last udp port in the rtp media range (inclusive)
    ///
    /// the range must be at least as wide as `workers`
    #[serde(default = "default_rtp_port_max")]
    pub rtp_port_max: u16,

    /// the quic port to use for cascading traffic (TODO)
    ///
    /// defaults to a random port
    #[serde(default)]
    pub quic_port: u16,

    /// the udp port that the builtin stun server should listen on (TODO)
    ///
    /// defaults to being disabled
    pub stun_port: Option<u16>,
}

fn default_voice_stats_interval_secs() -> u64 {
    5
}

fn default_rtp_port_min() -> u16 {
    56000
}

fn default_rtp_port_max() -> u16 {
    56999
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebtransportConfig {
    /// ip address to bind the udp socket to
    ///
    /// defaults to binding all interfaces (dual-stack)
    pub address: Option<IpAddr>,

    #[serde(default = "default_webtransport_port")]
    pub port: u16,

    /// public url that clients should connect to
    ///
    /// defaults to `api_url` with an `https` scheme, the configured port, and
    /// the `/api/v1/sync-webtransport` path
    pub url: Option<Url>,
}

fn default_webtransport_port() -> u16 {
    4433
}

impl ConfigScripts {
    /// the suffix that redex http handlers are publicly served under
    ///
    /// returns `None` if redexes are disabled
    pub fn public_suffix(&self) -> Option<&str> {
        if self.enabled {
            self.suffix.as_deref()
        } else {
            None
        }
    }
}

impl Default for ConfigScripts {
    fn default() -> Self {
        Self {
            enabled: Default::default(),
            suffix: Default::default(),
            limits: EvalLimits::strict(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigNats {
    /// the address of the nats server
    #[serde(default = "default_nats_addr")]
    pub addr: String,

    /// path to a nats credential file, if authentication is required
    // TODO: make this support Secret?
    pub credentials: Option<PathBuf>,
}

fn default_nats_addr() -> String {
    "localhost:4222".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConfigExperiments {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigSearch {
    /// buffer size split between indexing threads
    ///
    /// deaults to 100mb
    #[serde(default = "default_indexing_buffer_size")]
    pub indexing_buffer_size: usize,

    /// how frequently to commit the index (in seconds)
    ///
    /// defaults to 5 seconds
    #[serde(default = "default_commit_interval")]
    pub commit_interval: u64,

    /// the maximum of uncommitted changes to accumulate before forcing a commit
    ///
    /// defaults to 50,000
    #[serde(default = "default_max_uncommitted")]
    pub max_uncommitted: usize,

    /// the maximum number of etl workers to spawn
    ///
    /// defaults to 4
    #[serde(default = "default_import_concurrency")]
    pub import_concurrency: usize,

    /// path to the local filesystem cache for the search index
    pub cache_dir: Option<PathBuf>,
}

impl Default for ConfigSearch {
    fn default() -> Self {
        Self {
            indexing_buffer_size: default_indexing_buffer_size(),
            commit_interval: default_commit_interval(),
            max_uncommitted: default_max_uncommitted(),
            import_concurrency: default_import_concurrency(),
            cache_dir: None,
        }
    }
}

fn default_indexing_buffer_size() -> usize {
    100_000_000
}

fn default_commit_interval() -> u64 {
    15
}

fn default_max_uncommitted() -> usize {
    50_000
}

fn default_import_concurrency() -> usize {
    4
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ListenConfig {
    pub components: HashSet<ListenComponent>,

    #[serde(flatten)]
    pub transport: ListenTransport,
}

/// what to serve
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, EnumIter, strum::Display,
)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[strum(serialize_all = "snake_case")]
pub enum ListenComponent {
    /// the main rest api server, websocket sync, and
    Api,

    /// the media proxy server
    ///
    /// it's not recommended to have Api or Redex enabled with Media for the same listener
    Media,

    // TODO: merge redex serving here
    // /// http handlers for redexes
    // Redex,
    /// metrics for this service
    Metrics,
    // NOTE: should i add a WellKnown variant? what about a Html/Ui variant?
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum ListenTransport {
    /// listen on a tcp socket
    Tcp {
        #[serde(default = "default_address")]
        address: IpAddr,

        // NOTE: maybe i dont want to supply a default_port?
        #[serde(default = "default_port")]
        port: u16,
    },

    /// listen on a unix socket
    Unix { path: PathBuf },
}

impl Display for ListenTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ListenTransport::Tcp { address, port } => {
                write!(f, "http://{address}:{port}")
            }
            ListenTransport::Unix { path } => {
                write!(f, "http+unix://{}", path.display())
            }
        }
    }
}

fn default_listen() -> Vec<ListenConfig> {
    vec![
        ListenConfig {
            components: HashSet::from_iter([ListenComponent::Api, ListenComponent::Metrics]),
            transport: ListenTransport::Tcp {
                address: default_address(),
                port: default_port(),
            },
        },
        ListenConfig {
            components: HashSet::from_iter([ListenComponent::Media]),
            transport: ListenTransport::Tcp {
                address: default_address(),
                port: default_port() + 1,
            },
        },
    ]
}

fn default_address() -> IpAddr {
    Ipv4Addr::LOCALHOST.into()
}

fn default_port() -> u16 {
    4000
}

/// Configuration for an external media scanning service.
///
/// Media scanners are external services that analyze uploaded media files
/// and return confidence scores for various categories (e.g., NSFW content, malware).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigMediaScanner {
    /// The URL to POST scan requests to.
    pub scan_url: Url,

    /// The URL to GET for health checks.
    pub health_url: Url,

    /// The unique name of the media scanner (e.g., `nsfw`, `malware`).
    pub key: String,

    /// The current version of this scanner.
    ///
    /// This version is stored alongside scan results to track which scanner
    /// version was used for each scan.
    pub version: u16,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ConfigModeration {
    // TODO: add automod_lists
    // pub automod_lists: Vec<ConfigModerationSomething>,
    #[serde(default)]
    pub automod_media: Vec<ConfigModerationMediaScanner>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigModerationMediaScanner {
    /// which media scanner to use
    pub key: String,

    /// how high the score must be in order to count as a trigger
    pub threshold: f32,
}

/// configuration for the web ui
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ConfigUi {
    /// the path to the ui files to serve
    ///
    /// defaults to serving an embedded ui, if one exists
    pub path: Option<PathBuf>,
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, thiserror::Error)]
#[error("hostname not configured")]
pub struct HostnameNotConfigured;

impl Config {
    /// get the configured federation hostname, falling back to deprecated top-level `hostname`
    pub fn federation_hostname(&self) -> Option<&str> {
        self.federation
            .hostname
            .as_deref()
            .or(self.hostname.as_deref())
    }

    #[deprecated = "use hostname2"]
    pub fn hostname(&self) -> Result<&str> {
        let hostname = self
            .federation_hostname()
            .ok_or_else(|| ServerError::internal(HostnameNotConfigured))?;
        Ok(hostname)
    }

    /// get the federation hostname
    pub fn hostname2(&self) -> Result<Hostname> {
        let name = self
            .federation_hostname()
            .map(ToOwned::to_owned)
            .ok_or_else(|| ServerError::internal(HostnameNotConfigured))?;
        Ok(Hostname::new(name)?)
    }

    /// get the public url that clients should use for webtransport sync
    ///
    /// returns `None` when webtransport is disabled. if `webtransport.url` is
    /// set it's used verbatim, otherwise it's derived from `api_url`.
    pub fn webtransport_url(&self) -> Option<Url> {
        let wt = self.webtransport.as_ref()?;

        if let Some(url) = &wt.url {
            return Some(url.clone());
        }

        let mut url = self.api_url.clone();
        url.set_scheme("https").ok()?;
        url.set_path("/api/v1/sync-webtransport");
        url.set_port(Some(wt.port)).ok()?;
        Some(url)
    }

    /// get user agent string
    pub fn user_agent(&self) -> String {
        if let Some(ua) = &self.http.user_agent {
            return ua.to_string();
        }

        let host = self.federation_hostname().unwrap_or("secluded");
        let contact = self.http.contact.as_deref().unwrap_or("anonymous");

        format!("Lamprey/v{VERSION} ({contact}; {host}")
    }

    /// get user agent string
    pub fn user_agent_header_value(&self) -> Result<HeaderValue> {
        Ok(HeaderValue::from_str(&self.user_agent()).map_err(ServerError::internal)?)
    }
}

impl Config {
    pub fn lint(&self) -> Vec<HealthcheckIssue> {
        let mut issues = vec![];

        if self.http.contact.is_none() {
            issues.push(
                HealthcheckIssue::warning("config", "`http.contact` is not set")
                    .detail("Webmasters should be able to contact you if there are any issues.")
                    .suggestion("Set this field to your email or something."),
            );
        }

        let scanner_keys: HashSet<&str> =
            self.media.scanners.iter().map(|s| s.key.as_str()).collect();
        for scanner in &self.moderation.automod_media {
            if !scanner_keys.contains(scanner.key.as_str()) {
                issues.push(
                    HealthcheckIssue::error(
                        "config",
                        format!("media scanner `{}` not found", scanner.key),
                    )
                    .detail(format!(
                        "The moderation scanner `{}` is referenced in `moderation.automod_media` but not defined in `media.scanners`.",
                        scanner.key
                    ))
                    .suggestion("Add the scanner to `media.scanners` or fix the key in `moderation.automod_media`."),
                );
            }
        }

        if self.hostname.is_some() {
            issues.push(
                HealthcheckIssue::warning("config", "`hostname` is deprecated")
                    .detail("Top-level `hostname` has moved to `federation.hostname`.")
                    .suggestion("Move `hostname` under `[federation]` as `federation.hostname`."),
            );
        }

        if self.federation.enabled {
            issues.push(
                HealthcheckIssue::warning(
                    "config",
                    "federation is in development and not usable in production",
                )
                .detail("Federation support is incomplete and should not be enabled on production servers.")
                .suggestion("Set `federation.enabled = false` unless you are testing federation development."),
            );

            match self.federation_hostname() {
                None => {
                    issues.push(
                        HealthcheckIssue::error(
                            "config",
                            "`federation.enabled` is true but `federation.hostname` is not set",
                        )
                        .detail("Federation requires a public hostname to identify this server and sign outgoing requests.")
                        .suggestion("Set `federation.hostname` or disable federation."),
                    );
                }
                Some(hostname) => {
                    if Hostname::new(hostname.to_owned()).is_err() {
                        issues.push(
                            HealthcheckIssue::error(
                                "config",
                                format!("`federation.hostname` (`{hostname}`) is not a valid hostname"),
                            )
                            .detail("Federation requires a valid public hostname.")
                            .suggestion("Set `federation.hostname` to a valid hostname (for example `example.com`)."),
                        );
                    }
                }
            }
        }

        // TODO: more validation

        issues
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_deny_blocks_private_loopback_unspecified_link_local_and_v4_mapped() {
        let cfg = ConfigHttp::default();

        for denied in [
            "0.0.0.0",
            "0.1.2.3",
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "169.254.169.254",
            "::",
            "::1",
            "fe80::1",
            "febf::1",
            "fc00::1",
            "fd00:ec2::254",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:10.0.0.1",
            "::ffff:0.0.0.0",
        ] {
            let ip: IpAddr = denied.parse().expect("valid ip");
            assert!(cfg.is_ip_denied(ip), "expected {denied} to be denied");
        }

        for allowed in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "2606:2800:220:1:248:1893:25c8:1946",
            "::ffff:93.184.216.34",
        ] {
            let ip: IpAddr = allowed.parse().expect("valid ip");
            assert!(!cfg.is_ip_denied(ip), "expected {allowed} to be allowed");
        }
    }

    #[test]
    fn http_deny_url_host_catches_ip_literal_encodings() {
        let cfg = ConfigHttp::default();

        for denied in [
            "https://127.0.0.1/",
            "https://127.1/",
            "https://2130706433/",
            "https://0x7f000001/",
            "https://0177.0.0.1/",
            "https://127.0.0.1./",
            "https://0.0.0.0/",
            "https://169.254.169.254/latest/meta-data/",
            "https://[::1]/",
            "https://[::]/",
            "https://[::ffff:127.0.0.1]/",
            "https://[::ffff:7f00:1]/",
            "https://[0:0:0:0:0:ffff:169.254.169.254]/",
            "https://[fe80::1]/",
            "https://[fd00:ec2::254]/",
        ] {
            let url = Url::parse(denied).expect("valid url");
            assert!(
                cfg.is_url_host_denied(&url),
                "expected {denied} to be denied"
            );
        }

        for allowed in ["https://93.184.216.34/", "https://example.com/"] {
            let url = Url::parse(allowed).expect("valid url");
            assert!(
                !cfg.is_url_host_denied(&url),
                "expected {allowed} to be allowed"
            );
        }
    }

    fn test_config_json(extra: serde_json::Value) -> Config {
        let mut base = serde_json::json!({
            "rust_log": "info",
            "database_url": "postgres://user:pass@localhost:5432/chat",
            "api_url": "https://example.com",
            "cdn_url": "https://cdn.example.com",
            "html_url": "https://example.com",
            "blobs": { "type": "fs", "data_dir": "/tmp/blobs" },
            "oauth_provider": {},
            "http": { "contact": "admin@example.com" },
            "smtp": {
                "username": "system@example.com",
                "password": "secret",
                "host": "mail.example.com",
                "from": "system@example.com"
            }
        });
        if let (Some(base_obj), Some(extra_obj)) = (base.as_object_mut(), extra.as_object()) {
            for (k, v) in extra_obj {
                base_obj.insert(k.clone(), v.clone());
            }
        }
        serde_json::from_value(base).expect("valid test config")
    }

    #[test]
    fn federation_config_defaults_to_disabled() {
        let cfg = test_config_json(serde_json::json!({}));
        assert!(!cfg.federation.enabled);
        assert_eq!(cfg.federation.hostname, None);
        assert_eq!(cfg.federation_hostname(), None);
        assert!(cfg.hostname2().is_err());
        assert!(cfg.user_agent().contains("secluded"));
        assert!(cfg.lint().is_empty());
    }

    #[test]
    fn federation_config_hostname_without_enabled_stays_disabled() {
        let cfg = test_config_json(serde_json::json!({
            "federation": {
                "hostname": "chat.example.com"
            }
        }));
        assert!(!cfg.federation.enabled);
        assert_eq!(cfg.federation_hostname(), Some("chat.example.com"));
        assert_eq!(cfg.hostname2().unwrap().as_ref(), "chat.example.com");
        assert!(cfg.user_agent().contains("chat.example.com"));
        assert!(cfg.lint().is_empty());
    }

    #[test]
    fn deprecated_top_level_hostname_fallback_and_precedence() {
        use crate::types::health::HealthcheckSeverity;

        let legacy = test_config_json(serde_json::json!({
            "hostname": "legacy.example.com"
        }));
        assert!(!legacy.federation.enabled);
        assert_eq!(legacy.federation_hostname(), Some("legacy.example.com"));
        assert_eq!(legacy.hostname2().unwrap().as_ref(), "legacy.example.com");
        assert!(legacy.user_agent().contains("legacy.example.com"));
        let issues = legacy.lint();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].severity, HealthcheckSeverity::Warning);
        assert!(issues[0].message.contains("deprecated"));

        let both = test_config_json(serde_json::json!({
            "hostname": "legacy.example.com",
            "federation": {
                "enabled": true,
                "hostname": "new.example.com"
            }
        }));
        assert!(both.federation.enabled);
        assert_eq!(both.federation_hostname(), Some("new.example.com"));
        assert_eq!(both.hostname2().unwrap().as_ref(), "new.example.com");
        let issues = both.lint();
        assert_eq!(issues.len(), 2);
        assert!(
            issues
                .iter()
                .all(|i| i.severity == HealthcheckSeverity::Warning)
        );
        assert!(issues.iter().any(|i| i.message.contains("deprecated")));
        assert!(issues.iter().any(|i| i.message.contains("in development")));
    }

    #[test]
    fn federation_lint_warns_in_development_and_validates_hostname_when_enabled() {
        use crate::types::health::HealthcheckSeverity;

        let disabled = test_config_json(serde_json::json!({
            "federation": { "enabled": false, "hostname": "chat.example.com" }
        }));
        assert!(disabled.lint().is_empty());

        let missing_host = test_config_json(serde_json::json!({
            "federation": { "enabled": true }
        }));
        let issues = missing_host.lint();
        assert_eq!(issues.len(), 2);
        assert!(issues.iter().any(|i| {
            i.severity == HealthcheckSeverity::Warning
                && i.message.contains("in development")
                && i.message.contains("production")
        }));
        assert!(issues.iter().any(|i| {
            i.severity == HealthcheckSeverity::Error && i.message.contains("federation.hostname")
        }));

        let invalid_host = test_config_json(serde_json::json!({
            "federation": { "enabled": true, "hostname": "not a host!" }
        }));
        let issues = invalid_host.lint();
        assert_eq!(issues.len(), 2);
        assert!(issues.iter().any(|i| {
            i.severity == HealthcheckSeverity::Warning
                && i.message.contains("in development")
                && i.message.contains("production")
        }));
        assert!(issues.iter().any(|i| {
            i.severity == HealthcheckSeverity::Error && i.message.contains("not a valid hostname")
        }));

        let valid = test_config_json(serde_json::json!({
            "federation": { "enabled": true, "hostname": "chat.example.com" }
        }));
        let issues = valid.lint();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].severity, HealthcheckSeverity::Warning);
        assert!(issues[0].message.contains("in development"));
        assert!(issues[0].message.contains("production"));
    }
}
