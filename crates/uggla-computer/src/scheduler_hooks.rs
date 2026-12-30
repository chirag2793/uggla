use chrono::{DateTime, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleCheckInput {
    pub idle_secs: u64,
    pub ui_idle_threshold_secs: u64,
    pub tab_idle_threshold_secs: u64,
    pub pause_threshold_secs: u64,
    pub hibernate_threshold_secs: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleAction {
    Active,
    DimUi,
    SuspendTabs,
    PauseSandbox,
    Hibernate,
}

#[must_use]
pub const fn evaluate_idle_policy(input: IdleCheckInput) -> IdleAction {
    if input.idle_secs >= input.hibernate_threshold_secs {
        IdleAction::Hibernate
    } else if input.idle_secs >= input.pause_threshold_secs {
        IdleAction::PauseSandbox
    } else if input.idle_secs >= input.tab_idle_threshold_secs {
        IdleAction::SuspendTabs
    } else if input.idle_secs >= input.ui_idle_threshold_secs {
        IdleAction::DimUi
    } else {
        IdleAction::Active
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceCaps {
    pub max_sandboxes_per_host: u32,
    pub max_browsers_per_sandbox: u32,
    pub max_tabs_per_browser: u32,
    pub max_concurrent_runs_per_org: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostUsage {
    pub active_sandboxes: u32,
    pub sandbox_browsers: u32,
    pub browser_tabs: u32,
    pub org_running_runs: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionDecision {
    Allow,
    Reject(String),
}

#[must_use]
pub fn admit_workload(caps: &ResourceCaps, usage: &HostUsage) -> AdmissionDecision {
    if usage.active_sandboxes >= caps.max_sandboxes_per_host {
        return AdmissionDecision::Reject(format!(
            "host sandbox cap reached ({}/{})",
            usage.active_sandboxes, caps.max_sandboxes_per_host
        ));
    }
    if usage.sandbox_browsers >= caps.max_browsers_per_sandbox {
        return AdmissionDecision::Reject(format!(
            "sandbox browser cap reached ({}/{})",
            usage.sandbox_browsers, caps.max_browsers_per_sandbox
        ));
    }
    if usage.browser_tabs >= caps.max_tabs_per_browser {
        return AdmissionDecision::Reject(format!(
            "browser tab cap reached ({}/{})",
            usage.browser_tabs, caps.max_tabs_per_browser
        ));
    }
    if usage.org_running_runs >= caps.max_concurrent_runs_per_org {
        return AdmissionDecision::Reject(format!(
            "org concurrent run cap reached ({}/{})",
            usage.org_running_runs, caps.max_concurrent_runs_per_org
        ));
    }
    AdmissionDecision::Allow
}

#[derive(Debug, Clone)]
pub struct LayeredIdleController {
    last_activity: DateTime<Utc>,
    ui_idle_secs: u64,
    tab_idle_secs: u64,
    pause_secs: u64,
    hibernate_secs: u64,
}

impl LayeredIdleController {
    #[must_use]
    pub fn new(
        now: DateTime<Utc>,
        ui_idle_secs: u64,
        tab_idle_secs: u64,
        pause_secs: u64,
        hibernate_secs: u64,
    ) -> Self {
        Self {
            last_activity: now,
            ui_idle_secs,
            tab_idle_secs,
            pause_secs,
            hibernate_secs,
        }
    }

    pub fn record_activity(&mut self, now: DateTime<Utc>) {
        self.last_activity = now;
    }

    #[must_use]
    pub fn poll(&self, now: DateTime<Utc>) -> IdleAction {
        let idle_secs = now
            .signed_duration_since(self.last_activity)
            .num_seconds()
            .max(0) as u64;
        evaluate_idle_policy(IdleCheckInput {
            idle_secs,
            ui_idle_threshold_secs: self.ui_idle_secs,
            tab_idle_threshold_secs: self.tab_idle_secs,
            pause_threshold_secs: self.pause_secs,
            hibernate_threshold_secs: self.hibernate_secs,
        })
    }
}
