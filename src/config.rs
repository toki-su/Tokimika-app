//! Configuration from environment variables (and an optional `tomika.toml`).
//!
//! Environment variables use the names from `.env.example` (`DATABASE_URL`,
//! `STRIPE_SECRET_KEY`, …); figment maps them to the lowercase fields below.

use std::net::SocketAddr;

use figment::{
    providers::{Env, Format, Serialized, Toml},
    Figment,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub database_url: String,
    pub bind_addr: SocketAddr,
    /// Public origin of the site, e.g. `https://tomika.app` (used for CSRF origin checks and email links).
    pub public_url: String,
    /// At least 64 bytes; used to encrypt the session cookie.
    pub auth_secret: String,
    pub stripe_secret_key: Option<String>,
    pub stripe_webhook_secret: Option<String>,
    pub stripe_success_url: String,
    pub stripe_cancel_url: String,
    pub stripe_portal_return_url: String,
    /// `smtp://host:port` or `smtps://user:pass@host:465`; unset → emails are only logged.
    pub smtp_url: Option<String>,
    pub mail_from: String,
    /// `Secure` flag on the session cookie. Turn off only for plain-HTTP local development.
    pub cookie_secure: bool,
    /// `pretty` for development, `json` for production log collectors.
    pub log_format: String,
    /// Per-IP rate limiting on auth and waitlist endpoints.
    pub rate_limit: bool,
    /// Trust `X-Forwarded-For` / `Forwarded` (only behind a reverse proxy you control).
    pub trust_proxy: bool,
    pub static_dir: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            database_url: "postgres://tomika:tomika@localhost:5432/tomika".into(),
            bind_addr: "0.0.0.0:3000".parse().expect("valid default address"),
            public_url: "http://localhost:3000".into(),
            auth_secret: String::new(),
            stripe_secret_key: None,
            stripe_webhook_secret: None,
            stripe_success_url: "http://localhost:3000/account?checkout=success".into(),
            stripe_cancel_url: "http://localhost:3000/pricing".into(),
            stripe_portal_return_url: "http://localhost:3000/account".into(),
            smtp_url: None,
            mail_from: "Tomika Korea <no-reply@localhost>".into(),
            cookie_secure: true,
            log_format: "pretty".into(),
            rate_limit: true,
            trust_proxy: false,
            static_dir: "static".into(),
        }
    }
}

impl Config {
    pub fn load() -> anyhow::Result<Self> {
        let config: Config = Figment::from(Serialized::defaults(Config::default()))
            .merge(Toml::file("tomika.toml"))
            .merge(Env::raw().only(&[
                "DATABASE_URL", "BIND_ADDR", "PUBLIC_URL", "AUTH_SECRET", "STRIPE_SECRET_KEY",
                "STRIPE_WEBHOOK_SECRET", "STRIPE_SUCCESS_URL", "STRIPE_CANCEL_URL",
                "STRIPE_PORTAL_RETURN_URL", "SMTP_URL", "MAIL_FROM", "COOKIE_SECURE", "LOG_FORMAT",
                "RATE_LIMIT", "TRUST_PROXY", "STATIC_DIR",
            ]).map(|key| key.as_str().to_ascii_lowercase().into()))
            .extract()?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.auth_secret.len() >= 64, "AUTH_SECRET must be at least 64 characters");
        anyhow::ensure!(
            self.public_url.starts_with("http://") || self.public_url.starts_with("https://"),
            "PUBLIC_URL must start with http:// or https://"
        );
        Ok(())
    }

    /// Origin (scheme://host[:port]) of `public_url`, compared with the `Origin` header.
    pub fn public_origin(&self) -> &str {
        let url = self.public_url.trim_end_matches('/');
        match url.find("://").and_then(|i| url[i + 3..].find('/').map(|j| i + 3 + j)) {
            Some(end) => &url[..end],
            None => url,
        }
    }

    pub fn stripe_enabled(&self) -> bool {
        self.stripe_secret_key.as_deref().is_some_and(|k| !k.is_empty())
    }

    /// Configuration for tests: no Stripe, no SMTP, no rate limiting, plain HTTP.
    pub fn for_tests(database_url: String) -> Self {
        Self {
            database_url,
            auth_secret: "t".repeat(64),
            stripe_webhook_secret: Some("whsec_test_secret".into()),
            cookie_secure: false,
            rate_limit: false,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_is_scheme_host_port() {
        let mut c = Config::for_tests(String::new());
        c.public_url = "https://tomika.app/landing/".into();
        assert_eq!(c.public_origin(), "https://tomika.app");
        c.public_url = "http://localhost:3000".into();
        assert_eq!(c.public_origin(), "http://localhost:3000");
    }

    #[test]
    fn short_secret_is_rejected() {
        let mut c = Config::for_tests(String::new());
        c.auth_secret = "short".into();
        assert!(c.validate().is_err());
    }
}
