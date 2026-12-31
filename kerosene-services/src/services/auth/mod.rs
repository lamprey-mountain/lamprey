//! authentication primitives: password hashing, TOTP, recovery codes, and email auth

use std::time::{Duration as StdDuration, Instant};

use common::v1::types::AuditLogChange;
use common::v1::types::UserId;
use common::v1::types::auth::{AuthState, PasswordExecIdent, WebauthnAuthenticator};
use common::v1::types::email::EmailAddr;
use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::misc::binary::Binary;
use common::v1::types::util::{Changes, Time};
use common::v1::types::{MessageSync, Session, SessionId, SessionStatus};
use dashmap::DashMap;
use kerosene_core::types::auth::PasswordHash;
use lamprey_backend_data_postgres::types::EmailPurpose;
use time::Duration;
use uuid::Uuid;
use webauthn_rs::prelude::{Webauthn, WebauthnBuilder};

use crate::prelude::*;

use self::webauthn::PendingWebauthn;

mod totp;
mod webauthn;

/// how long a session stays in sudo mode
const SUDO_DURATION: Duration = Duration::minutes(5);

/// how long a session may wait for its second factor before a new login is required
const MFA_WINDOW: Duration = Duration::minutes(15);

/// session status for a user that still has to complete a second factor
fn bound_status(user_id: UserId) -> SessionStatus {
    SessionStatus::Bound {
        user_id,
        expires_at: Time::now_utc().saturating_add(MFA_WINDOW).into(),
    }
}

/// session status for a user that just entered sudo mode
fn sudo_status(user_id: UserId) -> SessionStatus {
    SessionStatus::Sudo {
        user_id,
        sudo_expires_at: Time::now_utc().saturating_add(SUDO_DURATION).into(),
    }
}

pub struct ServiceAuth {
    state: Globals,
    webauthn: Option<Webauthn>,
    webauthn_states: Arc<DashMap<SessionId, (PendingWebauthn, Instant)>>,
}

impl ServiceAuth {
    pub fn new(state: Globals) -> Self {
        let config = state.config();
        let webauthn = config
            .html_url
            .host_str()
            .ok_or_else(|| Error::Internal("missing host in html_url".to_owned()))
            .and_then(|host| {
                WebauthnBuilder::new(host, &config.html_url)
                    .and_then(|builder| builder.build())
                    .map_err(|err| Error::Internal(format!("failed to setup webauthn: {err}")))
            })
            .map_err(|err| {
                tracing::error!("{err}");
                err
            })
            .ok();

        let webauthn_states: Arc<DashMap<SessionId, (PendingWebauthn, Instant)>> =
            Arc::new(DashMap::new());

        let states = Arc::clone(&webauthn_states);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(StdDuration::from_secs(60)).await;
                states.retain(|_, (_, created)| created.elapsed() < StdDuration::from_secs(60 * 5));
            }
        });

        Self {
            state,
            webauthn,
            webauthn_states,
        }
    }

    /// Store the parameters and fresh salt alongside the digest in one PHC string.
    fn hash_password(password: &str) -> Result<PasswordHash> {
        let salt: [u8; 32] = rand::random();
        argon2::hash_encoded(password.as_bytes(), &salt, &argon2::Config::default())
            .map(PasswordHash::new)
            .map_err(|e| {
                tracing::error!("failed to hash password: {e}");
                Error::Internal("failed to hash password".to_owned())
            })
    }

    fn verify_password(password: &str, hash: &PasswordHash) -> bool {
        argon2::verify_encoded(hash.expose(), password.as_bytes()).unwrap_or(false)
    }

    /// collect the authentication state for a user
    pub async fn get_state(&self, user_id: UserId) -> Result<AuthState> {
        let mut txn = self.state.begin_read().await?;

        let (_secret, totp_enabled) = txn.auth_totp_get(user_id).await?.unwrap_or_default();
        let has_password = txn.auth_password_get(user_id).await?.is_some();
        let oauth_providers = txn.auth_oauth_get_all(user_id).await?;
        let has_email = !txn.user_email_list(user_id).await?.is_empty();

        let authenticators = txn
            .webauthn_credential_list(user_id)
            .await?
            .into_iter()
            .map(|credential| {
                Ok(WebauthnAuthenticator {
                    id: credential.id.into(),
                    name: credential.name,
                    credential_id: Binary::new(credential.credential_id)?,
                    created_at: credential.created_at.into(),
                    last_used: credential.last_used_at.map(Into::into),
                })
            })
            .collect::<Result<Vec<_>>>()?;

        Ok(AuthState {
            has_email,
            has_totp: totp_enabled,
            has_password,
            oauth_providers,
            authenticators,
        })
    }

    /// check that a user can still log in after an auth method is removed
    async fn ensure_can_still_login_after_removal(
        &self,
        user_id: UserId,
        simulate: impl FnOnce(&mut AuthState),
    ) -> Result<()> {
        let mut auth_state = self.get_state(user_id).await?;
        simulate(&mut auth_state);

        if !auth_state.can_login() {
            return Err(ApiError::from_code(ErrorCode::CannotRemoveLastAuthMethod).into());
        }

        Ok(())
    }

    /// set a session's status, invalidating cached sessions and returning the
    /// updated session
    async fn set_session_status(
        &self,
        session_id: SessionId,
        status: SessionStatus,
    ) -> Result<Session> {
        let mut txn = self.state.begin().await?;
        txn.session_set_status(session_id, status).await?;
        txn.commit().await?;

        let srv = self.state.services();
        srv.sessions.invalidate(session_id).await;
        let session = srv.sessions.get(session_id).await?;
        Ok((*session).clone())
    }

    /// broadcast a session status change, creating or updating as needed
    async fn broadcast_session_status(
        &self,
        session: Session,
        was_authenticated: bool,
    ) -> Result<()> {
        if was_authenticated {
            self.state
                .messaging()
                .broadcast_global(MessageSync::SessionUpdate { session })
                .await?;
        } else {
            self.state
                .messaging()
                .broadcast_global(MessageSync::SessionCreate { session })
                .await?;
        }
        Ok(())
    }

    /// set a session's status and broadcast the change
    async fn set_session_status_and_broadcast(
        &self,
        session_id: SessionId,
        status: SessionStatus,
        was_authenticated: bool,
    ) -> Result<()> {
        let session = self.set_session_status(session_id, status).await?;
        self.broadcast_session_status(session, was_authenticated)
            .await
    }

    /// set (or replace) a user's password
    pub async fn set_password(
        &self,
        user_id: UserId,
        password: &str,
    ) -> Result<Vec<AuditLogChange>> {
        let hash = Self::hash_password(password)?;

        let mut txn = self.state.begin().await?;
        let had_password = txn.auth_password_get(user_id).await?.is_some();
        txn.auth_password_set(user_id, &hash).await?;
        txn.commit().await?;

        Ok(Changes::new()
            .change("has_password", &had_password, &true)
            .build())
    }

    /// remove a user's password
    ///
    /// returns the audit log changes, or `None` if no password was set
    pub async fn delete_password(&self, user_id: UserId) -> Result<Option<Vec<AuditLogChange>>> {
        let has_password = {
            let mut txn = self.state.begin_read().await?;
            txn.auth_password_get(user_id).await?.is_some()
        };
        if !has_password {
            return Ok(None);
        }

        self.ensure_can_still_login_after_removal(user_id, |state| state.has_password = false)
            .await?;

        let mut txn = self.state.begin().await?;
        txn.auth_password_delete(user_id).await?;
        txn.commit().await?;

        Ok(Some(
            Changes::new().change("has_password", &true, &false).build(),
        ))
    }

    /// resolve who is trying to log in with a password
    pub async fn resolve_password_ident(&self, ident: &PasswordExecIdent) -> Result<UserId> {
        match ident {
            PasswordExecIdent::UserId { user_id } => Ok(*user_id),
            PasswordExecIdent::Email { email } => {
                let mut txn = self.state.begin_read().await?;
                Ok(txn.user_email_lookup(email).await?)
            }
        }
    }

    /// verify a password and authorize the session
    ///
    /// returns `true` if the session was authorized, or `false` if a second
    /// factor is still required
    pub async fn password_exec(
        &self,
        user_id: UserId,
        password: &str,
        session_id: SessionId,
    ) -> Result<bool> {
        let password_hash = {
            let mut txn = self.state.begin_read().await?;
            txn.auth_password_get(user_id).await?
        };

        let Some(stored_hash) = password_hash else {
            return Err(ApiError::from_code(ErrorCode::InvalidPassword).into());
        };

        if !Self::verify_password(password, &stored_hash) {
            return Err(ApiError::from_code(ErrorCode::InvalidPassword).into());
        }

        // no txn is open here, so it's safe to open a read txn via get_state
        let auth_state = self.get_state(user_id).await?;
        if auth_state.has_mfa() {
            self.set_session_status(session_id, bound_status(user_id))
                .await?;
            return Ok(false);
        }

        self.set_session_status(session_id, SessionStatus::Authorized { user_id })
            .await?;

        Ok(true)
    }

    /// upgrade a session to sudo mode without verifying a factor
    pub async fn sudo_upgrade(&self, session_id: SessionId, user_id: UserId) -> Result<()> {
        let status = sudo_status(user_id);
        let session = self.set_session_status(session_id, status).await?;
        self.state
            .messaging()
            .broadcast_global(MessageSync::SessionUpdate { session })
            .await?;
        Ok(())
    }

    /// downgrade a session out of sudo mode
    pub async fn sudo_downgrade(&self, session_id: SessionId, user_id: UserId) -> Result<()> {
        let session = self
            .set_session_status(session_id, SessionStatus::Authorized { user_id })
            .await?;
        self.state
            .messaging()
            .broadcast_global(MessageSync::SessionUpdate { session })
            .await?;
        Ok(())
    }

    /// remove an oauth provider from a user's account
    pub async fn delete_oauth(
        &self,
        user_id: UserId,
        provider: &str,
    ) -> Result<Vec<AuditLogChange>> {
        self.ensure_can_still_login_after_removal(user_id, |state| {
            state.oauth_providers.retain(|p| p != provider);
        })
        .await?;

        let start = self.get_state(user_id).await?;

        let mut txn = self.state.begin().await?;
        txn.auth_oauth_delete(provider.to_string(), user_id).await?;
        txn.commit().await?;

        let mut end = start.clone();
        end.oauth_providers.retain(|p| p != provider);

        Ok(Changes::new()
            .change(
                "oauth_providers",
                &start.oauth_providers,
                &end.oauth_providers,
            )
            .build())
    }

    /// send a "magic link" email to log in
    pub async fn email_login(&self, session_id: SessionId, addr: &str) -> Result<()> {
        self.email_auth_request(
            session_id,
            addr,
            EmailPurpose::Authn,
            "Login to lamprey",
            "click this link to login",
        )
        .await
    }

    /// send an email that also allows resetting the password
    pub async fn email_reset(&self, session_id: SessionId, addr: &str) -> Result<()> {
        self.email_auth_request(
            session_id,
            addr,
            EmailPurpose::Reset,
            "Lamprey password reset",
            "click this link to reset password",
        )
        .await
    }

    async fn email_auth_request(
        &self,
        session_id: SessionId,
        addr: &str,
        purpose: EmailPurpose,
        subject: &str,
        intro: &str,
    ) -> Result<()> {
        let email: EmailAddr = addr
            .to_owned()
            .try_into()
            .map_err(|_| ApiError::from_code(ErrorCode::InvalidData))?;

        let code = Uuid::new_v4().to_string();
        let mut url = self.state.config().html_url.join("email-auth")?;
        url.set_query(Some(&format!("code={code}")));
        let message = format!("{intro}: {url}\n\nif you didn't request this, ignore this email.");

        let mut txn = self.state.begin().await?;
        txn.auth_email_create(code, email.clone(), session_id, purpose)
            .await?;
        txn.commit().await?;

        self.state
            .services()
            .email
            .send(email, subject.to_owned(), message, None)
            .await?;

        Ok(())
    }

    /// consume an email auth code and authorize the session
    ///
    /// returns the user who logged in, what the code was for, and whether a
    /// second factor is still pending
    pub async fn email_complete(
        &self,
        session: &Session,
        addr: &str,
        code: String,
    ) -> Result<(UserId, EmailPurpose, bool)> {
        let email: EmailAddr = addr
            .to_owned()
            .try_into()
            .map_err(|_| ApiError::from_code(ErrorCode::InvalidData))?;

        let mut txn = self.state.begin().await?;
        let (req_addr, req_session, purpose) = txn.auth_email_use(code).await?;

        if req_addr != email || req_session != session.id {
            return Err(ApiError::from_code(ErrorCode::InvalidOrExpiredCode).into());
        }

        if session.status.is_authenticated()
            || (session.status.is_bound() && !session.status.bound_expired())
        {
            return Err(ApiError::from_code(ErrorCode::InvalidOrExpiredCode).into());
        }

        let user_id = txn.user_email_lookup(&email).await?;
        let (_secret, totp_enabled) = txn.auth_totp_get(user_id).await?.unwrap_or_default();
        let has_authenticator = !txn.webauthn_credential_list(user_id).await?.is_empty();
        let mfa_pending = totp_enabled || has_authenticator;
        let status = match &purpose {
            EmailPurpose::Authn => {
                if mfa_pending {
                    bound_status(user_id)
                } else {
                    SessionStatus::Authorized { user_id }
                }
            }
            // a password reset is a single factor, it only enters sudo mode once
            // the second factor is completed
            EmailPurpose::Reset => {
                if mfa_pending {
                    bound_status(user_id)
                } else {
                    sudo_status(user_id)
                }
            }
        };
        txn.session_set_status(session.id, status).await?;
        txn.commit().await?;

        let srv = self.state.services();
        srv.sessions.invalidate(session.id).await;
        let session = srv.sessions.get(session.id).await?;
        self.state
            .messaging()
            .broadcast_global(MessageSync::SessionCreate {
                session: (*session).clone(),
            })
            .await?;

        Ok((user_id, purpose, mfa_pending))
    }
}

#[cfg(test)]
mod tests {
    use super::{PasswordHash, ServiceAuth};

    #[test]
    fn password_round_trip() {
        let hash = ServiceAuth::hash_password("test password").unwrap();
        assert!(ServiceAuth::verify_password("test password", &hash));
        assert!(!ServiceAuth::verify_password("wrong password", &hash));
        assert_eq!(format!("{hash:?}"), "PasswordHash([REDACTED])");
        let malformed = PasswordHash::new("malformed".into());
        assert!(!ServiceAuth::verify_password("test password", &malformed));
    }

    #[test]
    fn verifies_stored_parameters_instead_of_current_defaults() {
        let hash =
            argon2::hash_encoded(b"example", b"example salt", &argon2::Config::owasp3()).unwrap();
        let hash = PasswordHash::new(hash);
        assert!(ServiceAuth::verify_password("example", &hash));
    }
}
