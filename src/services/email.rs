//! Outgoing email over SMTP (lettre). Without `SMTP_URL` messages are only logged.

use lettre::{
    message::header::ContentType, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
};

use crate::config::Config;

#[derive(Clone)]
pub struct Mailer {
    transport: Option<AsyncSmtpTransport<Tokio1Executor>>,
    from: String,
    public_url: String,
}

impl Mailer {
    pub fn from_config(config: &Config) -> anyhow::Result<Self> {
        let transport = match config.smtp_url.as_deref().filter(|u| !u.is_empty()) {
            Some(url) => Some(AsyncSmtpTransport::<Tokio1Executor>::from_url(url)?.build()),
            None => None,
        };
        Ok(Self { transport, from: config.mail_from.clone(), public_url: config.public_url.trim_end_matches('/').to_string() })
    }

    /// Sends in the background: a slow or failing SMTP server never blocks a request or a webhook.
    pub fn send(&self, to: &str, subject: &str, body: String) {
        let Some(transport) = self.transport.clone() else {
            tracing::info!(to, subject, "email not sent: SMTP_URL is not configured");
            return;
        };
        let message = match (self.from.parse(), to.parse()) {
            (Ok(from), Ok(to_addr)) => Message::builder()
                .from(from)
                .to(to_addr)
                .subject(subject)
                .header(ContentType::TEXT_PLAIN)
                .body(body),
            _ => {
                tracing::warn!(to, "email not sent: invalid address");
                return;
            }
        };
        let Ok(message) = message else {
            tracing::warn!(to, "email not sent: message could not be built");
            return;
        };
        let to = to.to_string();
        tokio::spawn(async move {
            if let Err(error) = transport.send(message).await {
                tracing::warn!(%to, %error, "email delivery failed");
            }
        });
    }

    pub fn waitlist_welcome(&self, to: &str) {
        self.send(
            to,
            "Tomika Korea: вы в списке ожидания",
            format!(
                "Спасибо! Мы напишем на этот адрес, когда Tomika Korea появится в Chrome Web Store.\n\n\
                 Пока можно установить расширение вручную: {}/#install\n\n\
                 Если вы не оставляли этот адрес, просто проигнорируйте письмо.",
                self.public_url
            ),
        );
    }

    pub fn payment_failed(&self, to: &str) {
        self.send(
            to,
            "Tomika Korea: не удалось списать оплату",
            format!(
                "Мы не смогли списать оплату подписки Tomika Korea Pro. Подписка помечена как просроченная.\n\n\
                 Проверьте способ оплаты: {}/account → «Управлять подпиской».",
                self.public_url
            ),
        );
    }
}
