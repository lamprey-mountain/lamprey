use std::error::Error as StdError;
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use hickory_resolver::{
    TokioResolver,
    config::{GOOGLE, LookupIpStrategy, ResolverConfig},
    net::runtime::TokioRuntimeProvider,
};
use kerosene_core::config::ConfigHttp;
use reqwest::{
    Client, Method, Request, Response,
    dns::{Addrs, Name, Resolve, Resolving},
    redirect,
};
use tracing::{Span, debug, field, instrument, warn};
use url::Url;

use crate::{
    error::{Error, Result},
    prelude::*,
};

const MAX_REDIRECTS: usize = 10;

pub struct ServiceHttp {
    client: Client,
    config: Arc<ConfigHttp>,
}

/// DNS resolver that resolves once via Hickory DNS, rejects if any returned
/// address falls in [`ConfigHttp::deny`], and returns the verified addresses
/// pinned for the subsequent TCP connect.
struct DenyListResolver {
    config: Arc<ConfigHttp>,
    resolver: TokioResolver,
}

#[derive(Debug)]
struct DeniedIpError;

impl ServiceHttp {
    pub fn new(state: Globals) -> Self {
        let config = Arc::new(state.config().http.clone());
        let user_agent = state
            .config()
            .user_agent_header_value()
            .expect("should always be valid user agent");

        let redirect_config = Arc::clone(&config);
        let redirect_policy = redirect::Policy::custom(move |attempt| {
            if redirect_config.is_url_host_denied(attempt.url()) {
                debug!(
                    url.host = attempt.url().host_str().unwrap_or(""),
                    "blocked redirect to denied ip literal"
                );
                return attempt.error(DeniedIpError);
            }
            redirect::Policy::limited(MAX_REDIRECTS).redirect(attempt)
        });

        let client = Client::builder()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(5))
            .redirect(redirect_policy)
            .user_agent(user_agent)
            .https_only(true)
            .dns_resolver(DenyListResolver::new(Arc::clone(&config)))
            .build()
            .expect("failed to build http client");
        Self { client, config }
    }

    /// make a http GET request to this url
    #[instrument(
        name = "http.client.get",
        skip_all,
        fields(
            url.host = url.host_str().unwrap_or(""),
            url.path = url.path(),
            http.response.status_code = field::Empty,
        ),
        err,
    )]
    pub async fn get(&self, url: Url) -> Result<Response> {
        let res = self.execute(Request::new(Method::GET, url)).await?;
        Span::current().record("http.response.status_code", res.status().as_u16());
        Ok(res.error_for_status()?)
    }

    /// execute an http request, enforcing the configured ip deny list before connecting
    #[instrument(
        name = "http.client.execute",
        skip_all,
        fields(
            http.request.method = request.method().as_str(),
            url.host = request.url().host_str().unwrap_or(""),
            url.path = request.url().path(),
            http.response.status_code = field::Empty,
        ),
        err,
    )]
    pub async fn execute(&self, request: Request) -> Result<Response> {
        if self.config.is_url_host_denied(request.url()) {
            debug!(
                url.host = request.url().host_str().unwrap_or(""),
                "blocked request to denied ip literal"
            );
            return Err(Error::BadStatic("url blacklisted"));
        }

        let res = self
            .client
            .execute(request)
            .await
            .map_err(map_reqwest_error)?;
        Span::current().record("http.response.status_code", res.status().as_u16());
        Ok(res)
    }

    // TODO: add more queries
    // oauth: get profile url with bearer token
    // oauth: post revocation url with bearer token
    // oauth: post exchange code for coken token url
    // media: post scan request to url
    // federation: send sync/ping
    // federation: get resource

    // TODO: fix and add these methods:
    // /// send an http request. does not sign the request.
    // pub async fn send_unsigned<E: Endpoint>(&self, req: E::Request) -> Result<E::Response> {
    //     let res = self.client.execute(req.encode()).await?;
    //     Ok(E::Response::extract(res).unwrap())
    // }

    // /// send an http request. signs the request for federation.
    // pub async fn send_signed<E: Endpoint>(&self, req: E::Request) -> Result<E::Response> {
    //     todo!()
    // }
}

impl DenyListResolver {
    fn new(config: Arc<ConfigHttp>) -> Self {
        let mut builder = TokioResolver::builder_tokio().unwrap_or_else(|err| {
            warn!("failed to load system dns config, falling back to google dns: {err}");
            TokioResolver::builder_with_config(
                ResolverConfig::udp_and_tcp(&GOOGLE),
                TokioRuntimeProvider::default(),
            )
        });
        builder.options_mut().ip_strategy = LookupIpStrategy::Ipv6AndIpv4;
        let resolver = builder.build().expect("failed to build dns resolver");
        Self { config, resolver }
    }
}

impl Resolve for DenyListResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let config = Arc::clone(&self.config);
        let resolver = self.resolver.clone();
        Box::pin(async move {
            let lookup = resolver.lookup_ip(name.as_str()).await?;
            let addrs: Vec<SocketAddr> = lookup.iter().map(|ip| SocketAddr::new(ip, 0)).collect();
            if addrs.is_empty() {
                return Err(Box::new(io::Error::new(
                    io::ErrorKind::AddrNotAvailable,
                    "dns resolution returned no addresses",
                )) as Box<dyn StdError + Send + Sync>);
            }
            for addr in &addrs {
                if config.is_ip_denied(addr.ip()) {
                    debug!(ip = %addr.ip(), "blocked request to denied resolved ip");
                    return Err(Box::new(DeniedIpError) as Box<dyn StdError + Send + Sync>);
                }
            }
            let addrs: Addrs = Box::new(addrs.into_iter());
            Ok(addrs)
        })
    }
}

impl fmt::Display for DeniedIpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ip address is in the http deny list")
    }
}

impl StdError for DeniedIpError {}

fn map_reqwest_error(err: reqwest::Error) -> Error {
    if is_denied_ip_error(&err) {
        Error::BadStatic("url blacklisted")
    } else {
        Error::Reqwest(err)
    }
}

fn is_denied_ip_error(err: &(dyn StdError + 'static)) -> bool {
    let mut source = Some(err);
    while let Some(current) = source {
        if current.is::<DeniedIpError>() {
            return true;
        }
        source = current.source();
    }
    false
}
