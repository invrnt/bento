//! Port of `bento/application/jobs.py`.

use std::sync::Arc;

use chrono::{DateTime, Utc};

use bento_domain::device::{
    DeviceConditions, DevicePolicy, JobDeferral, NO_DEFERRAL, PERMISSIVE_CONDITIONS, job_deferral,
};
use bento_domain::errors::DomainError;
use bento_domain::jobs::Job;
use bento_ports::device::DeviceConditionsPort;
use bento_ports::jobs::JobQueuePort;
use bento_ports::repositories::ClockPort;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListJobsQuery {
    pub cursor: Option<String>,
    pub limit: i64,
}

impl Default for ListJobsQuery {
    fn default() -> Self {
        Self {
            cursor: None,
            limit: 50,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListJobsResult {
    pub items: Vec<Job>,
    pub next_cursor: Option<String>,
}

pub struct JobsUseCases {
    jobs: Arc<dyn JobQueuePort>,
    clock: Arc<dyn ClockPort>,
}

impl JobsUseCases {
    pub fn new(jobs: Arc<dyn JobQueuePort>, clock: Arc<dyn ClockPort>) -> Self {
        Self { jobs, clock }
    }

    pub async fn list_jobs(&self, query: &ListJobsQuery) -> Result<ListJobsResult, DomainError> {
        let (items, next_cursor) = self.jobs.list(query.cursor.as_deref(), query.limit).await?;
        Ok(ListJobsResult { items, next_cursor })
    }

    pub async fn retry_failed_job(&self, job_id: &str) -> Result<Job, DomainError> {
        let job = self
            .jobs
            .get(job_id)
            .await?
            .ok_or_else(|| DomainError::job_not_found(job_id))?;
        let updated = job.retry(self.clock.now())?;
        self.jobs.save(&updated).await?;
        Ok(updated)
    }
}

/// The current device policy (Python: a `Callable[[], DevicePolicy]`).
pub type DevicePolicyFn = Arc<dyn Fn() -> DevicePolicy + Send + Sync>;

/// The run-now override instant, if any (Python: a `Callable[[], datetime | None]`).
pub type RunNowFn = Arc<dyn Fn() -> Option<DateTime<Utc>> + Send + Sync>;

/// What the worker asks before claiming: which job classes are deferred now. Implemented by [`JobEligibility`]
/// (Android) and [`AlwaysEligible`] (desktop/headless).
pub trait JobEligibilityPort: Send + Sync {
    fn current(&self) -> JobDeferral;

    fn conditions(&self) -> DeviceConditions;
}

/// The current job deferral: device conditions x device policy settings x the run-now override.
pub struct JobEligibility {
    conditions: Arc<dyn DeviceConditionsPort>,
    policy: DevicePolicyFn,
    run_now: RunNowFn,
}

impl JobEligibility {
    /// `run_now` defaults to "no override" (Python `lambda: None`).
    pub fn new(conditions: Arc<dyn DeviceConditionsPort>, policy: DevicePolicyFn, run_now: Option<RunNowFn>) -> Self {
        Self {
            conditions,
            policy,
            run_now: run_now.unwrap_or_else(|| Arc::new(|| None)),
        }
    }

    pub fn current(&self) -> JobDeferral {
        let conditions = self.conditions.snapshot();
        if conditions == PERMISSIVE_CONDITIONS {
            return NO_DEFERRAL;
        }
        job_deferral(&conditions, &(self.policy)(), (self.run_now)())
    }

    pub fn conditions(&self) -> DeviceConditions {
        self.conditions.snapshot()
    }
}

impl JobEligibilityPort for JobEligibility {
    fn current(&self) -> JobDeferral {
        JobEligibility::current(self)
    }

    fn conditions(&self) -> DeviceConditions {
        JobEligibility::conditions(self)
    }
}

/// Desktop/headless: nothing is ever deferred.
#[derive(Debug, Clone, Copy, Default)]
pub struct AlwaysEligible;

impl AlwaysEligible {
    pub fn current(&self) -> JobDeferral {
        NO_DEFERRAL
    }

    pub fn conditions(&self) -> DeviceConditions {
        PERMISSIVE_CONDITIONS
    }
}

impl JobEligibilityPort for AlwaysEligible {
    fn current(&self) -> JobDeferral {
        AlwaysEligible::current(self)
    }

    fn conditions(&self) -> DeviceConditions {
        AlwaysEligible::conditions(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bento_ports::device::{DeviceConditionsCallback, Unsubscribe};
    use parking_lot::Mutex;

    struct FixedConditions(Mutex<DeviceConditions>);

    impl DeviceConditionsPort for FixedConditions {
        fn snapshot(&self) -> DeviceConditions {
            *self.0.lock()
        }

        fn subscribe(&self, _callback: DeviceConditionsCallback) -> Unsubscribe {
            Box::new(|| {})
        }
    }

    #[test]
    fn permissive_conditions_never_defer_and_desktop_is_always_eligible() {
        let conditions = Arc::new(FixedConditions(Mutex::new(DeviceConditions::default())));
        let eligibility = JobEligibility::new(conditions, Arc::new(DevicePolicy::default), None);
        assert_eq!(eligibility.current(), JobDeferral::default());
        assert_eq!(eligibility.conditions(), DeviceConditions::default());
        assert_eq!(AlwaysEligible.current(), JobDeferral::default());
        assert_eq!(AlwaysEligible.conditions(), DeviceConditions::default());
    }

    #[test]
    fn real_conditions_go_through_the_policy() {
        let offline = DeviceConditions {
            online: false,
            ..DeviceConditions::default()
        };
        let conditions = Arc::new(FixedConditions(Mutex::new(offline)));
        let eligibility = JobEligibility::new(conditions, Arc::new(DevicePolicy::default), None);
        assert_eq!(
            eligibility.current(),
            job_deferral(&offline, &DevicePolicy::default(), None)
        );
    }
}
