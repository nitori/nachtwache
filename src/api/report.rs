//! The settings of the daily report email, and a test of its way out.

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Serialize;

use crate::app::AppState;
use crate::config::{Config, SmtpTls};
use crate::report;
use crate::report::mail::Mailer;
use crate::time::ApiTime;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/report", get(settings))
        .route("/report/test", post(test))
}

/// How the report is set up, as the running process sees it. The password
/// is never part of it, only its length.
#[derive(Debug, Serialize)]
struct SettingsResponse {
    /// Whether the report goes out by email.
    enabled: bool,
    /// Why it does not, if it does not.
    problem: Option<String>,
    sender: Option<String>,
    recipients: Vec<String>,
    time: String,
    timezone: String,
    next_report_at: Option<ApiTime>,
    /// `smtp` or `sendmail`: the way the email takes with these settings.
    transport: &'static str,
    sendmail: SendmailResponse,
    smtp: SmtpResponse,
}

#[derive(Debug, Serialize)]
struct SendmailResponse {
    path: String,
    /// Whether there is such a file where nachtwache runs.
    exists: bool,
}

#[derive(Debug, Serialize)]
struct SmtpResponse {
    host: Option<String>,
    /// The port that is used: the configured one, or the usual one of `tls`.
    port: u16,
    tls: SmtpTls,
    username: Option<String>,
    /// Characters of the password; `null` if none is set.
    password_length: Option<usize>,
}

impl SettingsResponse {
    fn new(config: &Config) -> Self {
        let problem = match Mailer::from_config(config) {
            Ok(Some(_)) => None,
            Ok(None) if config.report_sender.is_none() => {
                Some("No sender is set (report_sender).".to_owned())
            }
            Ok(None) => Some("No recipient is set (report_recipients).".to_owned()),
            Err(err) => Some(format!("{err:#}")),
        };
        Self {
            enabled: problem.is_none(),
            problem,
            sender: config.report_sender.clone(),
            recipients: config.report_recipients.clone(),
            time: config.report_time.clone(),
            timezone: config.report_timezone.clone(),
            next_report_at: ApiTime::opt(report::next_report_at(config)),
            transport: if config.smtp_host.is_some() {
                "smtp"
            } else {
                "sendmail"
            },
            sendmail: SendmailResponse {
                path: config.sendmail_path.display().to_string(),
                exists: config.sendmail_path.is_file(),
            },
            smtp: SmtpResponse {
                host: config.smtp_host.clone(),
                port: config.smtp_port.unwrap_or(config.smtp_tls.default_port()),
                tls: config.smtp_tls,
                username: config.smtp_username.clone(),
                password_length: config
                    .smtp_password
                    .as_ref()
                    .map(|password| password.chars().count()),
            },
        }
    }
}

/// How a test email fared.
#[derive(Debug, Serialize)]
struct TestResponse {
    sent: bool,
    /// What went wrong, with everything the mail server or sendmail said.
    error: Option<String>,
}

/// `GET /report`
async fn settings(State(state): State<AppState>) -> Json<SettingsResponse> {
    Json(SettingsResponse::new(&state.config))
}

/// `POST /report/test`: sends a test email to the recipients of the report,
/// the way the report would go. A failure is the answer, not an error of the
/// API: it is what the caller wants to see.
async fn test(State(state): State<AppState>) -> Json<TestResponse> {
    let result = match Mailer::from_config(&state.config) {
        Ok(Some(mailer)) => mailer.send(&report::mail::test_mail()).await,
        Ok(None) => Err(anyhow::anyhow!(
            "no sender or no recipient is set, so no email goes out"
        )),
        Err(err) => Err(err),
    };
    if let Err(err) = &result {
        tracing::warn!(error = ?err, "test email failed");
    }
    Json(TestResponse {
        sent: result.is_ok(),
        error: result.err().map(|err| format!("{err:#}")),
    })
}
