use std::{sync::Arc, time::Duration};

use common::v1::types::email::EmailAddr;
use lamprey_backend_data_postgres::DbEmailQueue;
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::{Mailbox, MultiPart},
    transport::smtp::authentication::Credentials,
};
use tokio::sync::Notify;
use tokio::time::sleep;
use tracing::{error, info};

use crate::prelude::*;

/// fallback poll interval for worker 0 when idle
const IDLE_POLL_INTERVAL: Duration = Duration::from_secs(30);

/// backoff delay after a worker error
const ERROR_BACKOFF: Duration = Duration::from_secs(5);

pub struct ServiceEmail {
    state: Globals,
    mailer: AsyncSmtpTransport<Tokio1Executor>,
    notify: Arc<Notify>,
}

impl ServiceEmail {
    pub fn new(state: Globals) -> Self {
        let config = state.config().smtp.clone();
        let password = config
            .password
            .load()
            .expect("TODO: better error handling")
            .to_string();
        let creds = Credentials::new(config.username, password);
        let mailer = AsyncSmtpTransport::<Tokio1Executor>::relay(&config.host)
            .unwrap()
            .credentials(creds)
            .build();

        Self {
            state,
            mailer,
            notify: Arc::new(Notify::new()),
        }
    }

    pub fn start_background_tasks(&self) {
        let num_workers = self.state.config().email_queue_workers;
        info!("Starting {} email queue workers", num_workers);

        for i in 0..num_workers {
            info!("Email worker {} started", i);
            tokio::spawn(Self::worker(
                self.state.clone(),
                self.notify.clone(),
                i == 0,
            ));
        }
    }

    #[tracing::instrument(
        name = "email.send",
        skip_all,
        fields(email.subject = %subject),
        err,
    )]
    pub async fn send(
        &self,
        to: EmailAddr,
        subject: String,
        plain_text_body: String,
        html_body: Option<String>,
    ) -> Result<()> {
        let from_addr = self.state.config().smtp.from.clone();
        let mut txn = self.state.begin().await?;
        txn.email_queue_insert(
            to.into_inner(),
            from_addr,
            subject,
            plain_text_body,
            html_body,
        )
        .await?;
        txn.commit().await?;
        self.notify.notify_one();
        Ok(())
    }

    #[tracing::instrument(name = "email.worker", skip_all)]
    async fn worker(state: Globals, notify: Arc<Notify>, is_primary: bool) {
        loop {
            let srv = state.services();
            match srv.email.process_email_queue_item().await {
                Ok(true) => {
                    notify.notify_one();
                }
                Ok(false) => {
                    if is_primary {
                        tokio::select! {
                            _ = notify.notified() => {}
                            _ = sleep(IDLE_POLL_INTERVAL) => {}
                        }
                    } else {
                        notify.notified().await;
                    }
                }
                Err(e) => {
                    error!("Error processing email queue item: {:?}", e);
                    sleep(ERROR_BACKOFF).await; // Error, wait before retrying
                }
            }
        }
    }

    #[tracing::instrument(
        name = "email.process",
        skip_all,
        fields(email.id = tracing::field::Empty),
        err,
    )]
    async fn process_email_queue_item(&self) -> Result<bool> {
        let mut data = self.state.begin().await?;
        let email_item = data.email_queue_claim().await?;

        if let Some(item) = email_item {
            let item_id = item.id;
            tracing::Span::current().record("email.id", tracing::field::display(&item_id));
            info!("Claimed email with ID: {}", item_id);
            let email = match build_email(item) {
                Ok(email) => email,
                Err(e) => {
                    error!("Failed to build email with ID {}: {:?}", item_id, e);
                    data.email_queue_fail(e.to_string(), item_id).await?;
                    data.commit().await?;
                    return Ok(true);
                }
            };

            match self.mailer.send(email).await {
                Ok(_) => {
                    info!("Successfully sent email with ID: {}", item_id);
                    data.email_queue_finish(item_id).await?;
                }
                Err(e) => {
                    error!("Failed to send email with ID {}: {:?}", item_id, e);
                    data.email_queue_fail(e.to_string(), item_id).await?;
                }
            }
            data.commit().await?;
            Ok(true)
        } else {
            data.rollback().await?;
            Ok(false)
        }
    }

    pub async fn test(&self) -> Result<()> {
        self.mailer.test_connection().await.unwrap();
        Ok(())
    }
}

fn build_email(item: DbEmailQueue) -> Result<Message> {
    let from: Mailbox = item
        .from_addr
        .parse()
        .map_err(|e| Error::Internal(format!("invalid from address: {e}")))?;
    let to: Mailbox = Mailbox::new(
        Some("user".to_owned()),
        item.to_addr
            .parse()
            .map_err(|e| Error::Internal(format!("invalid to address: {e}")))?,
    );
    let body = MultiPart::alternative_plain_html(
        item.plain_text_body.clone(),
        item.html_body
            .unwrap_or_else(|| html_escape(item.plain_text_body)),
    );
    Message::builder()
        .from(from)
        .to(to)
        .date_now()
        .subject(item.subject)
        .multipart(body)
        .map_err(|e| Error::Internal(e.to_string()))
}

fn html_escape(s: String) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::html_escape;

    #[test]
    fn html_escape_individual_chars() {
        assert_eq!(html_escape("&".to_owned()), "&amp;");
        assert_eq!(html_escape("<".to_owned()), "&lt;");
        assert_eq!(html_escape(">".to_owned()), "&gt;");
        assert_eq!(html_escape("\"".to_owned()), "&quot;");
        assert_eq!(html_escape("'".to_owned()), "&#39;");
    }

    #[test]
    fn html_escape_mixed_html_and_entities() {
        assert_eq!(
            html_escape(r#"<a href="x">a & b's</a>"#.to_owned()),
            "&lt;a href=&quot;x&quot;&gt;a &amp; b&#39;s&lt;/a&gt;"
        );
        assert_eq!(html_escape("&lt;".to_owned()), "&amp;lt;");
        assert_eq!(html_escape("plain text 123".to_owned()), "plain text 123");
    }
}

#[cfg(test)]
mod build_email_tests {
    use super::build_email;
    use lamprey_backend_data_postgres::DbEmailQueue;
    use uuid::Uuid;

    fn sample_item(from_addr: &str) -> DbEmailQueue {
        DbEmailQueue {
            id: Uuid::nil(),
            to_addr: "alice@example.com".to_owned(),
            from_addr: from_addr.to_owned(),
            subject: "hello".to_owned(),
            plain_text_body: "hi".to_owned(),
            html_body: Some("<p>hi</p>".to_owned()),
        }
    }

    fn header_line(msg: &lettre::Message, prefix: &str) -> Option<String> {
        let raw = String::from_utf8(msg.formatted()).expect("utf-8 email");
        raw.lines()
            .find(|line| line.starts_with(prefix))
            .map(|line| line.trim_end_matches('\r').to_owned())
    }

    #[test]
    fn build_email_uses_from_addr_bare_address() {
        let msg = build_email(sample_item("noreply@localhost")).expect("valid bare addr");
        assert_eq!(
            header_line(&msg, "From:").as_deref(),
            Some("From: noreply@localhost")
        );

        let msg = build_email(sample_item("noreply@example.com")).expect("valid domain addr");
        assert_eq!(
            header_line(&msg, "From:").as_deref(),
            Some("From: noreply@example.com")
        );
    }

    #[test]
    fn build_email_uses_from_addr_named_mailbox() {
        let msg = build_email(sample_item(r#""system" <system@example.com>"#))
            .expect("valid documented mailbox");
        assert_eq!(
            header_line(&msg, "From:").as_deref(),
            Some("From: system <system@example.com>")
        );

        let msg =
            build_email(sample_item("Lamprey Mail <noreply@example.com>")).expect("valid mailbox");
        assert_eq!(
            header_line(&msg, "From:").as_deref(),
            Some(r#"From: "Lamprey Mail" <noreply@example.com>"#)
        );

        let msg = build_email(sample_item("<noreply@example.com>")).expect("valid angle-addr");
        assert_eq!(
            header_line(&msg, "From:").as_deref(),
            Some("From: noreply@example.com")
        );
    }

    #[test]
    fn build_email_rejects_invalid_addresses() {
        assert!(build_email(sample_item("")).is_err());
        assert!(build_email(sample_item("not-an-email")).is_err());

        let mut bad_to = sample_item("noreply@example.com");
        bad_to.to_addr = "not-an-email".to_owned();
        assert!(build_email(bad_to).is_err());
    }
}
