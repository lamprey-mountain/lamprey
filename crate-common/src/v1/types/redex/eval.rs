use std::collections::HashMap;

use bytes::Bytes;
use lamprey_macros::record;

use crate::{
    util::registry::export_models,
    v1::types::{DeployId, EvalId, MessageSync, RedexId, UserId, misc::Time},
};

/// a redex being run
#[record]
pub struct Eval {
    pub id: EvalId,
    pub redex_id: RedexId,
    pub deploy_id: DeployId,
    pub created_at: Time,
    pub started_at: Option<Time>,
    pub result: Option<EvalResult>,
    pub input: EvalInputSummary,
}

/// terminal result of a finished eval
#[record]
#[derive(Copy, PartialEq, Eq)]
pub struct EvalResult {
    pub ended_at: Time,
    pub outcome: EvalOutcome,
}

/// how a finished eval terminated
#[record]
#[derive(Copy, PartialEq, Eq)]
pub enum EvalOutcome {
    /// exited cleanly
    Succeeded,

    /// uncaught runtime error or crash recovery
    Crashed,

    /// stopped manually or force-deleted
    Killed,

    /// stopped because a newer deploy took over
    Replaced,

    /// hit wall-clock or execution limit
    Timeout,
}

/// request to start a redex run via trigger
#[record]
pub struct EvalCreateManual {
    /// start in the background
    ///
    /// returns 202 accepted instead of blocking until it can return 200 ok
    #[cfg_attr(feature = "serde", serde(rename = "async"))]
    pub run_async: bool,

    /// the id of the input that triggered this run
    pub trigger_id: String,
}

/// valid input for a script
#[derive(Debug, Clone)]
pub enum EvalInput {
    /// only extract
    Extraction,

    /// manual trigger
    Manual { id: String, user_id: UserId },

    /// http request
    Http { request: http::Request<Bytes> },

    /// api event (MessageSync)
    Event { event: Box<MessageSync> },
}

#[record]
#[serde(tag = "type")]
pub enum EvalInputSummary {
    Extraction,

    /// manual trigger
    Manual {
        id: String,
        user_id: UserId,
    },

    /// http request
    Http {
        request: HttpRequestSummary,
    },

    /// api event
    Event {
        #[cfg_attr(feature = "utoipa", schema(no_recursion))]
        event: Box<MessageSync>,
    },
}

#[record]
pub struct HttpRequestSummary {
    pub request_method: String,
    pub request_url: String,
    pub request_headers: HashMap<String, String>,
    pub response_headers: HashMap<String, String>,
    pub response_status: u16,
}

impl Eval {
    /// returns whether this eval has terminated
    #[inline]
    pub const fn is_terminal(&self) -> bool {
        self.result.is_some()
    }

    /// returns the terminal outcome if this eval has finished
    #[inline]
    pub const fn outcome(&self) -> Option<EvalOutcome> {
        match self.result {
            Some(result) => Some(result.outcome),
            None => None,
        }
    }
}

impl From<EvalInput> for EvalInputSummary {
    fn from(value: EvalInput) -> Self {
        match value {
            EvalInput::Extraction => EvalInputSummary::Extraction,
            EvalInput::Manual { id, user_id } => EvalInputSummary::Manual { id, user_id },
            EvalInput::Http { request } => EvalInputSummary::Http {
                request: HttpRequestSummary {
                    request_method: request.method().to_string(),
                    request_url: request.uri().to_string(),
                    request_headers: request
                        .headers()
                        .iter()
                        .filter_map(|(name, value)| {
                            // TODO: warn on header drop?
                            Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
                        })
                        .collect(),
                    // TODO: populate later
                    response_headers: Default::default(),
                    response_status: Default::default(),
                },
            },
            EvalInput::Event { event } => EvalInputSummary::Event { event },
        }
    }
}

export_models!(
    Eval,
    EvalResult,
    EvalOutcome,
    EvalCreateManual,
    EvalInputSummary,
    HttpRequestSummary
);

#[cfg(test)]
mod tests {
    use super::*;

    fn make_eval(started_at: Option<Time>, result: Option<EvalResult>) -> Eval {
        Eval {
            id: EvalId::new(),
            redex_id: RedexId::new(),
            deploy_id: DeployId::new(),
            created_at: Time::now_utc(),
            started_at,
            result,
            input: EvalInputSummary::Extraction,
        }
    }

    #[test]
    fn helpers_reflect_started_and_result() {
        let now = Time::now_utc();

        let creating = make_eval(None, None);
        assert!(!creating.is_terminal());
        assert!(creating.started_at.is_none());
        assert_eq!(creating.outcome(), None);

        let active = make_eval(Some(now), None);
        assert!(!active.is_terminal());
        assert!(active.started_at.is_some());
        assert_eq!(active.outcome(), None);

        let failed_before_start = make_eval(
            None,
            Some(EvalResult {
                ended_at: now,
                outcome: EvalOutcome::Crashed,
            }),
        );
        assert!(failed_before_start.is_terminal());
        assert!(failed_before_start.started_at.is_none());
        assert_eq!(failed_before_start.outcome(), Some(EvalOutcome::Crashed));

        let succeeded = make_eval(
            Some(now),
            Some(EvalResult {
                ended_at: now,
                outcome: EvalOutcome::Succeeded,
            }),
        );
        assert!(succeeded.is_terminal());
        assert!(succeeded.started_at.is_some());
        assert_eq!(succeeded.outcome(), Some(EvalOutcome::Succeeded));
    }

    #[cfg(feature = "serde")]
    #[test]
    fn eval_roundtrips_json() {
        let now = Time::now_utc();
        let eval = make_eval(
            Some(now),
            Some(EvalResult {
                ended_at: now,
                outcome: EvalOutcome::Timeout,
            }),
        );
        let value = serde_json::to_value(&eval).expect("serialize eval");
        assert!(value.get("status").is_none());
        assert!(value.get("stopped_at").is_none());
        assert!(value.get("started_at").is_some());
        assert_eq!(value["result"]["outcome"], "Timeout");

        let roundtripped: Eval = serde_json::from_value(value).expect("deserialize eval");
        assert_eq!(roundtripped.outcome(), Some(EvalOutcome::Timeout));
        assert!(roundtripped.started_at.is_some());
    }
}
