use std::sync::Arc;

use sqlx::PgPool;

use crate::{config::Config, services::email::Mailer};

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    /// `None` when `STRIPE_SECRET_KEY` is not configured; payment endpoints then answer 503.
    pub stripe: Option<stripe::Client>,
    pub config: Arc<Config>,
    pub mailer: Mailer,
}

impl AppState {
    pub fn new(pool: PgPool, config: Config) -> anyhow::Result<Self> {
        let stripe = config
            .stripe_secret_key
            .as_deref()
            .filter(|k| !k.is_empty())
            .map(stripe::Client::new);
        let mailer = Mailer::from_config(&config)?;
        Ok(Self { pool, stripe, config: Arc::new(config), mailer })
    }

    pub fn stripe(&self) -> Result<&stripe::Client, crate::error::AppError> {
        self.stripe.as_ref().ok_or(crate::error::AppError::StripeDisabled)
    }
}
