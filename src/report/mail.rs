//! Sending the report email: by handing it to the server's `sendmail`, or
//! through an SMTP server if one is configured.

use std::time::Duration;

use anyhow::Context;
use lettre::message::Mailbox;
use lettre::message::header::ContentType;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSendmailTransport, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

use super::text::Mail;
use crate::config::{Config, SmtpTls};

const SMTP_TIMEOUT: Duration = Duration::from_secs(30);

/// How the email leaves.
enum Transport {
    /// Called as `sendmail -i -f <sender> -- <recipients>` with the email on
    /// its input.
    Sendmail(AsyncSendmailTransport<Tokio1Executor>),
    Smtp(AsyncSmtpTransport<Tokio1Executor>),
}

/// Where the report goes and how.
pub struct Mailer {
    sender: Mailbox,
    recipients: Vec<Mailbox>,
    transport: Transport,
}

impl Mailer {
    /// The mailer the configuration describes. `None` without a sender or
    /// without a recipient: then no email goes out. With `smtp_host` the
    /// email goes through that server, otherwise to `sendmail`.
    pub fn from_config(config: &Config) -> anyhow::Result<Option<Self>> {
        let Some(sender) = &config.report_sender else {
            return Ok(None);
        };
        if config.report_recipients.is_empty() {
            return Ok(None);
        }
        let sender = mailbox(sender).context("report_sender")?;
        let recipients = config
            .report_recipients
            .iter()
            .map(|recipient| mailbox(recipient).context("report_recipients"))
            .collect::<anyhow::Result<Vec<_>>>()?;

        let transport = match &config.smtp_host {
            Some(host) => Transport::Smtp(smtp(config, host)?),
            None => {
                if !config.sendmail_path.is_file() {
                    anyhow::bail!(
                        "the report has a sender and a recipient but no way out: there is no \
                         `{}` (sendmail_path), and no smtp_host is set",
                        config.sendmail_path.display()
                    );
                }
                Transport::Sendmail(AsyncSendmailTransport::new_with_command(
                    &config.sendmail_path,
                ))
            }
        };
        Ok(Some(Self {
            sender,
            recipients,
            transport,
        }))
    }

    /// Sends one email to all recipients.
    pub async fn send(&self, mail: &Mail) -> anyhow::Result<()> {
        let mut message = Message::builder()
            .from(self.sender.clone())
            .subject(mail.subject.as_str());
        for recipient in &self.recipients {
            message = message.to(recipient.clone());
        }
        let message = message
            .header(ContentType::TEXT_PLAIN)
            .body(mail.body.clone())
            .context("cannot build the email")?;
        match &self.transport {
            Transport::Sendmail(sendmail) => {
                sendmail
                    .send(message)
                    .await
                    .context("sendmail did not take the email")?;
            }
            Transport::Smtp(smtp) => {
                smtp.send(message)
                    .await
                    .context("the mail server did not take the email")?;
            }
        }
        Ok(())
    }
}

fn smtp(config: &Config, host: &str) -> anyhow::Result<AsyncSmtpTransport<Tokio1Executor>> {
    let builder = match config.smtp_tls {
        SmtpTls::Starttls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host)
            .with_context(|| format!("smtp_host `{host}`"))?,
        SmtpTls::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(host)
            .with_context(|| format!("smtp_host `{host}`"))?,
        SmtpTls::None => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host),
    };
    let mut builder = builder
        .port(config.smtp_port.unwrap_or(config.smtp_tls.default_port()))
        .timeout(Some(SMTP_TIMEOUT));
    if let Some(username) = &config.smtp_username {
        builder = builder.credentials(Credentials::new(
            username.clone(),
            config.smtp_password.clone().unwrap_or_default(),
        ));
    }
    Ok(builder.build())
}

/// An email that says nothing but that sending works.
pub fn test_mail() -> Mail {
    Mail {
        subject: "nachtwache: test email".to_owned(),
        body: "This is a test of the settings of nachtwache's daily report.\n\
               If you can read it, the report will reach you the same way.\n"
            .to_owned(),
    }
}

/// Reads `ops@example.org` or `nachtwache <ops@example.org>`.
fn mailbox(value: &str) -> anyhow::Result<Mailbox> {
    value
        .parse()
        .with_context(|| format!("`{value}` is not an email address"))
}
