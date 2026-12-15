//! Postgres: the rows bets point to and, from Task 6 on, bets and the ledger (ADR 0012 item 6).

use anyhow::Context;
use tokio::sync::Mutex;
use tokio_postgres::NoTls;

/// A match row as risk knows it.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchRow {
    pub match_id: String,
    pub home_team: String,
    pub away_team: String,
    /// Seconds since the epoch: the first event until the kick-off is seen.
    pub kickoff_at_s: f64,
    /// `SCHEDULED`, `LIVE`, `FINISHED` or `ABANDONED` (`match_status`).
    pub status: &'static str,
    pub home_score: u32,
    pub away_score: u32,
}

const UPSERT_MATCH: &str = "
    INSERT INTO matches (id, home_team, away_team, kickoff_at, status, home_score, away_score)
    VALUES ($1::text::uuid, $2, $3, to_timestamp($4::float8), $5::text::match_status,
            $6::int::smallint, $7::int::smallint)
    ON CONFLICT (id) DO UPDATE SET
        kickoff_at = EXCLUDED.kickoff_at,
        status = EXCLUDED.status,
        home_score = EXCLUDED.home_score,
        away_score = EXCLUDED.away_score";

pub struct Store {
    url: String,
    connection: Mutex<Option<tokio_postgres::Client>>,
}

impl Store {
    pub fn new(url: &str) -> Self {
        Self {
            url: url.to_owned(),
            connection: Mutex::new(None),
        }
    }

    async fn client(
        &self,
    ) -> anyhow::Result<tokio::sync::MutexGuard<'_, Option<tokio_postgres::Client>>> {
        let mut guard = self.connection.lock().await;
        if guard.as_ref().is_none_or(tokio_postgres::Client::is_closed) {
            let (client, connection) = tokio_postgres::connect(&self.url, NoTls)
                .await
                .context("connecting to postgres")?;
            tokio::spawn(async move {
                if let Err(error) = connection.await {
                    tracing::warn!(%error, "postgres connection closed");
                }
            });
            *guard = Some(client);
        }
        Ok(guard)
    }

    pub async fn upsert_match(&self, row: &MatchRow) -> anyhow::Result<()> {
        let guard = self.client().await?;
        let client = guard.as_ref().expect("connected above");
        let home_score = i32::try_from(row.home_score).unwrap_or(i32::MAX);
        let away_score = i32::try_from(row.away_score).unwrap_or(i32::MAX);
        client
            .execute(
                UPSERT_MATCH,
                &[
                    &row.match_id,
                    &row.home_team,
                    &row.away_team,
                    &row.kickoff_at_s,
                    &row.status,
                    &home_score,
                    &away_score,
                ],
            )
            .await
            .context("upserting match")?;
        Ok(())
    }
}
