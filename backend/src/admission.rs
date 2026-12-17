//! In-process admission shared by bearer and browser requests after resolving the account.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;
use uuid::Uuid;

use crate::errors::ApiError;
use crate::telemetry::Telemetry;

const WINDOW: Duration = Duration::from_secs(60);
const MAX_ACCOUNTS: usize = 4096;
const REQUESTS_PER_WINDOW: u16 = 240;
const WRITE_SLOTS: usize = 2;
const READ_SLOTS: usize = 8;

/// Enforce per-account concurrency and short-term rate limits on one service instance.
#[derive(Default)]
pub struct Admission {
    accounts: Mutex<HashMap<Uuid, Budget>>,
    telemetry: Option<Arc<Telemetry>>,
}

struct Budget {
    window_start: Instant,
    requests: u16,
    reads: Arc<Semaphore>,
    writes: Arc<Semaphore>,
}

impl Admission {
    /// Create an admission controller that records fixed-reason rejections in `telemetry`.
    pub(crate) fn with_telemetry(telemetry: Arc<Telemetry>) -> Self {
        Self {
            accounts: Mutex::new(HashMap::new()),
            telemetry: Some(telemetry),
        }
    }

    /// Charge verified accounts only. Reclaim expired counters without evicting active permits.
    pub(crate) fn admit(&self, account: Uuid, write: bool) -> Result<OwnedSemaphorePermit, ApiError> {
        let Ok(mut accounts) = self.accounts.lock() else {
            self.record_rejection("account_capacity");
            return Err(ApiError::RequestCapacity);
        };
        if accounts.len() >= MAX_ACCOUNTS && !accounts.contains_key(&account) {
            accounts.retain(|_, budget| {
                budget.window_start.elapsed() < WINDOW
                    || budget.writes.available_permits() != WRITE_SLOTS
                    || budget.reads.available_permits() != READ_SLOTS
            });
            if accounts.len() >= MAX_ACCOUNTS {
                self.record_rejection("account_capacity");
                return Err(ApiError::RequestCapacity);
            }
        }
        let budget = accounts.entry(account).or_insert_with(|| Budget {
            window_start: Instant::now(),
            requests: 0,
            reads: Arc::new(Semaphore::new(READ_SLOTS)),
            writes: Arc::new(Semaphore::new(WRITE_SLOTS)),
        });
        if budget.window_start.elapsed() >= WINDOW {
            budget.window_start = Instant::now();
            budget.requests = 0;
        }
        if budget.requests >= REQUESTS_PER_WINDOW {
            self.record_rejection("account_rate_limit");
            return Err(ApiError::AccountRateLimit);
        }
        let slots = if write { &budget.writes } else { &budget.reads };
        let Ok(permit) = Arc::clone(slots).try_acquire_owned() else {
            self.record_rejection(if write {
                "account_write_concurrency"
            } else {
                "account_read_concurrency"
            });
            return Err(ApiError::AccountRateLimit);
        };
        budget.requests = budget.requests.saturating_add(1);
        Ok(permit)
    }

    fn record_rejection(&self, reason: &'static str) {
        if let Some(telemetry) = &self.telemetry {
            telemetry.record_admission_rejection(reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn one_account_cannot_take_all_write_slots_or_spend_another_accounts_budget() {
        let admission = Admission::default();
        let first = Uuid::now_v7();
        let other = Uuid::now_v7();
        let one = admission.admit(first, true).unwrap();
        let two = admission.admit(first, true).unwrap();
        // Concurrency rejection must not burn the per-window request budget.
        assert!(matches!(admission.admit(first, true), Err(ApiError::AccountRateLimit)));
        drop(admission.admit(other, true).unwrap());
        drop((one, two));
        for _ in 2..REQUESTS_PER_WINDOW {
            drop(admission.admit(first, true).unwrap());
        }
        assert!(matches!(admission.admit(first, false), Err(ApiError::AccountRateLimit)));
        drop(admission.admit(other, false).unwrap());
        tokio::time::advance(WINDOW).await;
        drop(admission.admit(first, true).unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_table_refuses_new_accounts_until_idle_ones_expire() {
        let admission = Admission::default();
        let known = fill(&admission, 4095);
        // The 4096th account still fits.
        drop(admission.admit(Uuid::now_v7(), false).unwrap());
        assert!(matches!(
            admission.admit(Uuid::now_v7(), false),
            Err(ApiError::RequestCapacity)
        ));
        // Known accounts keep their budget while the table is full.
        drop(admission.admit(known, false).unwrap());

        tokio::time::advance(Duration::from_millis(59_999)).await;
        assert!(matches!(
            admission.admit(Uuid::now_v7(), false),
            Err(ApiError::RequestCapacity)
        ));
        tokio::time::advance(Duration::from_millis(1)).await;
        drop(admission.admit(Uuid::now_v7(), false).unwrap());
        assert_eq!(admission.accounts.lock().unwrap().len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn expired_accounts_holding_a_write_permit_are_not_evicted() {
        let admission = Admission::default();
        let permits = hold_permits(&admission, true);
        tokio::time::advance(WINDOW).await;
        assert!(matches!(
            admission.admit(Uuid::now_v7(), true),
            Err(ApiError::RequestCapacity)
        ));
        drop(permits);
        drop(admission.admit(Uuid::now_v7(), true).unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn expired_accounts_holding_a_read_permit_are_not_evicted() {
        let admission = Admission::default();
        let permits = hold_permits(&admission, false);
        tokio::time::advance(WINDOW).await;
        assert!(matches!(
            admission.admit(Uuid::now_v7(), false),
            Err(ApiError::RequestCapacity)
        ));
        drop(permits);
        drop(admission.admit(Uuid::now_v7(), false).unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn rejections_are_counted_by_reason() {
        let telemetry = Arc::new(Telemetry::new().unwrap());
        let admission = Admission::with_telemetry(Arc::clone(&telemetry));
        let account = Uuid::now_v7();
        let writes = [
            admission.admit(account, true).unwrap(),
            admission.admit(account, true).unwrap(),
        ];
        admission.admit(account, true).unwrap_err();
        let reads: Vec<_> = (0..8).map(|_| admission.admit(account, false).unwrap()).collect();
        admission.admit(account, false).unwrap_err();
        drop((writes, reads));
        for _ in 10..240 {
            drop(admission.admit(account, false).unwrap());
        }
        admission.admit(account, false).unwrap_err();
        admission.admit(account, false).unwrap_err();
        fill(&admission, 4095);
        admission.admit(Uuid::now_v7(), false).unwrap_err();

        let scrape = telemetry.render_prometheus().unwrap();
        for (reason, count) in [
            ("account_write_concurrency", 1),
            ("account_read_concurrency", 1),
            ("account_rate_limit", 2),
            ("account_capacity", 1),
        ] {
            assert!(
                scrape
                    .lines()
                    .any(|line| line.starts_with("fieldlog_admission_rejections")
                        && line.contains(&format!("reason=\"{reason}\""))
                        && line.ends_with(&format!(" {count}"))),
                "{reason}: {scrape}"
            );
        }
    }

    /// Admit and release one read for `count` new accounts, returning the last of them.
    fn fill(admission: &Admission, count: usize) -> Uuid {
        let mut last = Uuid::nil();
        for _ in 0..count {
            last = Uuid::now_v7();
            drop(admission.admit(last, false).unwrap());
        }
        last
    }

    /// Fill the table with accounts that each keep one write or read permit.
    fn hold_permits(admission: &Admission, write: bool) -> Vec<OwnedSemaphorePermit> {
        (0..4096)
            .map(|_| admission.admit(Uuid::now_v7(), write).unwrap())
            .collect()
    }
}
