// SPDX-License-Identifier: GPL-3.0-only
//! Multi-step AI agent DAG tool-call planner for Vegavis.
//!
//! Schedules tool invocations with explicit dependency edges:
//! - Deterministic topological validation and cycle rejection
//! - Parallel-eligible readiness scheduling (`ready_steps`)
//! - **Collar** capability pre-flight checks requiring explicit user consent for
//!   write, network, and command-execution tools
//! - Bounded exponential retry backoff on transient step failures
//! - Reverse-completion-order compensating rollback on fatal step failure

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use crate::skills::{CollarGrant, CollarRight};

/// Lifecycle state of a single step in a [`ToolPlan`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepStatus {
    /// Waiting on one or more upstream dependencies to reach `Done`.
    Pending,
    /// All dependencies are `Done`; eligible to run (in parallel with other `Ready` steps).
    Ready,
    /// Currently executing.
    Running,
    /// Completed successfully.
    Done,
    /// Terminated with a fatal error or exhausted retries.
    Failed,
    /// Previously `Done`, then compensated in reverse order after a downstream fatal failure.
    RolledBack,
}

/// Side-effect classification of a tool call used for Collar pre-flight consent gating.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolEffect {
    /// Pure inspection or read-only query; does not require interactive user consent.
    ReadOnly,
    /// Modifies files, settings, or persistent state; requires `CollarRight::Files` and consent.
    Write,
    /// Performs outbound network traffic; requires `CollarRight::Network` and consent.
    Network,
    /// Runs a shell or subprocess command; requires `CollarRight::Shell` and consent.
    Exec,
}

impl ToolEffect {
    /// Returns `true` when SexOS Collar policy requires explicit user consent before execution.
    pub fn requires_consent(self) -> bool {
        matches!(self, Self::Write | Self::Network | Self::Exec)
    }

    /// Returns the implicit [`CollarRight`] required by this side-effect class, if any.
    pub fn implicit_right(self) -> Option<CollarRight> {
        match self {
            Self::ReadOnly => None,
            Self::Write => Some(CollarRight::Files),
            Self::Network => Some(CollarRight::Network),
            Self::Exec => Some(CollarRight::Shell),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::Write => "write",
            Self::Network => "network",
            Self::Exec => "exec",
        }
    }
}

/// Bounded exponential retry backoff policy for a [`PlanStep`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Maximum number of retry attempts after the initial failure (0 = no retries).
    pub max_retries: u32,
    /// Initial backoff delay in milliseconds for retry attempt #1.
    pub base_backoff_ms: u64,
    /// Hard upper bound on any computed backoff delay in milliseconds.
    pub max_backoff_ms: u64,
}

impl RetryPolicy {
    pub const fn new(max_retries: u32, base_backoff_ms: u64, max_backoff_ms: u64) -> Self {
        let clamped_base = if base_backoff_ms > max_backoff_ms {
            max_backoff_ms
        } else {
            base_backoff_ms
        };
        Self {
            max_retries,
            base_backoff_ms: clamped_base,
            max_backoff_ms,
        }
    }

    /// No retries on failure.
    pub const fn none() -> Self {
        Self {
            max_retries: 0,
            base_backoff_ms: 0,
            max_backoff_ms: 0,
        }
    }

    /// Deterministic bounded exponential backoff for 1-indexed `retry_attempt`.
    ///
    /// Computes `min(base_backoff_ms * 2^(retry_attempt - 1), max_backoff_ms)` without overflow.
    pub fn backoff_for_attempt(&self, retry_attempt: u32) -> u64 {
        if retry_attempt == 0 || self.base_backoff_ms == 0 || self.max_backoff_ms == 0 {
            return 0;
        }
        let shift = retry_attempt.saturating_sub(1).min(62);
        let factor = 1u64 << shift;
        self.base_backoff_ms
            .saturating_mul(factor)
            .min(self.max_backoff_ms)
    }
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self::new(2, 250, 4_000)
    }
}

/// Compensating action invoked if a completed step must be rolled back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompensationAction {
    pub tool: String,
    pub args_json: String,
    pub description: String,
}

impl CompensationAction {
    pub fn new(
        tool: impl Into<String>,
        args_json: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            tool: tool.into(),
            args_json: args_json.into(),
            description: description.into(),
        }
    }
}

/// One node in a multi-step tool execution DAG.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanStep {
    pub id: String,
    pub tool: String,
    pub args_json: String,
    pub effect: ToolEffect,
    pub required_rights: Vec<CollarRight>,
    pub depends_on: Vec<String>,
    pub retry_policy: RetryPolicy,
    pub compensation: Option<CompensationAction>,
    pub status: StepStatus,
    pub retries_used: u32,
    pub last_error: Option<String>,
    pub output: Option<String>,
    pub consent_granted: bool,
    pub completed_seq: Option<u64>,
}

impl PlanStep {
    pub fn new(
        id: impl Into<String>,
        tool: impl Into<String>,
        args_json: impl Into<String>,
        effect: ToolEffect,
    ) -> Self {
        Self {
            id: id.into(),
            tool: tool.into(),
            args_json: args_json.into(),
            effect,
            required_rights: Vec::new(),
            depends_on: Vec::new(),
            retry_policy: RetryPolicy::default(),
            compensation: None,
            status: StepStatus::Pending,
            retries_used: 0,
            last_error: None,
            output: None,
            consent_granted: false,
            completed_seq: None,
        }
    }

    pub fn depends_on<I, S>(mut self, deps: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.depends_on = deps.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_rights<I>(mut self, rights: I) -> Self
    where
        I: IntoIterator<Item = CollarRight>,
    {
        self.required_rights = rights.into_iter().collect();
        self
    }

    pub fn with_retry(mut self, policy: RetryPolicy) -> Self {
        self.retry_policy = policy;
        self
    }

    pub fn with_compensation(mut self, action: CompensationAction) -> Self {
        self.compensation = Some(action);
        self
    }

    /// Returns all effective Collar rights required by this step (explicit + implicit from `effect`).
    pub fn effective_rights(&self) -> Vec<CollarRight> {
        let mut rights: BTreeSet<CollarRight> = self.required_rights.iter().cloned().collect();
        if let Some(implicit) = self.effect.implicit_right() {
            rights.insert(implicit);
        }
        rights.into_iter().collect()
    }

    /// Returns `true` if this step still needs interactive user consent before execution.
    pub fn needs_consent(&self) -> bool {
        self.effect.requires_consent() && !self.consent_granted
    }
}

/// Errors produced when building or advancing a [`ToolPlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    DuplicateStepId(String),
    SelfDependency(String),
    UnknownDependency {
        step_id: String,
        missing_dep: String,
    },
    CycleDetected(Vec<String>),
    UnknownStep(String),
    InvalidTransition {
        step_id: String,
        from: StepStatus,
        action: &'static str,
    },
    PlanAborted,
    MissingCollarRights {
        step_id: String,
        missing: Vec<CollarRight>,
    },
    ConsentRequired {
        step_id: String,
        effect: ToolEffect,
    },
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateStepId(id) => write!(f, "duplicate step id `{id}`"),
            Self::SelfDependency(id) => write!(f, "step `{id}` cannot depend on itself"),
            Self::UnknownDependency { step_id, missing_dep } => {
                write!(f, "step `{step_id}` depends on unknown step `{missing_dep}`")
            }
            Self::CycleDetected(nodes) => {
                write!(f, "cycle detected in tool plan: {}", nodes.join(" -> "))
            }
            Self::UnknownStep(id) => write!(f, "unknown step id `{id}`"),
            Self::InvalidTransition { step_id, from, action } => {
                write!(f, "cannot {action} step `{step_id}` from state {from:?}")
            }
            Self::PlanAborted => write!(f, "tool plan has been aborted after fatal failure"),
            Self::MissingCollarRights { step_id, missing } => {
                let labels: Vec<&str> = missing.iter().map(CollarRight::label).collect();
                write!(f, "step `{step_id}` missing Collar rights: {}", labels.join(", "))
            }
            Self::ConsentRequired { step_id, effect } => {
                write!(
                    f,
                    "step `{step_id}` ({}) requires explicit user consent",
                    effect.label()
                )
            }
        }
    }
}

impl std::error::Error for PlanError {}

/// One issue surfaced during Collar pre-flight validation of a [`ToolPlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PreflightIssue {
    MissingCollarRights {
        step_id: String,
        tool: String,
        missing: Vec<CollarRight>,
    },
    ConsentRequired {
        step_id: String,
        tool: String,
        effect: ToolEffect,
    },
}

/// Summary of Collar capability and consent checks across all steps in a [`ToolPlan`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreflightReport {
    pub issues: Vec<PreflightIssue>,
}

impl PreflightReport {
    pub fn is_ok(&self) -> bool {
        self.issues.is_empty()
    }

    pub fn consent_required_steps(&self) -> Vec<&str> {
        self.issues
            .iter()
            .filter_map(|issue| match issue {
                PreflightIssue::ConsentRequired { step_id, .. } => Some(step_id.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn missing_rights_steps(&self) -> Vec<&str> {
        self.issues
            .iter()
            .filter_map(|issue| match issue {
                PreflightIssue::MissingCollarRights { step_id, .. } => Some(step_id.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// Record of a single step rolled back during fatal failure recovery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollbackEntry {
    pub step_id: String,
    pub tool: String,
    pub compensation: Option<CompensationAction>,
}

/// Result of reporting a step failure to [`ToolPlan::fail_step`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FailureOutcome {
    /// Transient failure within retry budget: step returned to `Ready` with bounded backoff.
    RetryScheduled {
        step_id: String,
        retry_attempt: u32,
        max_retries: u32,
        backoff_ms: u64,
    },
    /// Fatal failure (or retries exhausted): completed steps rolled back in reverse completion order.
    FatalRolledBack {
        failed_step_id: String,
        rolled_back: Vec<RollbackEntry>,
    },
}

impl FailureOutcome {
    /// Returns only the rollback entries that carry a concrete [`CompensationAction`],
    /// preserving reverse completion order.
    pub fn compensating_actions(&self) -> Vec<(&str, &CompensationAction)> {
        match self {
            Self::RetryScheduled { .. } => Vec::new(),
            Self::FatalRolledBack { rolled_back, .. } => rolled_back
                .iter()
                .filter_map(|entry| {
                    entry
                        .compensation
                        .as_ref()
                        .map(|action| (entry.step_id.as_str(), action))
                })
                .collect(),
        }
    }
}

/// Validated multi-step DAG execution planner for Vegavis tool calls.
#[derive(Clone, Debug)]
pub struct ToolPlan {
    steps: Vec<PlanStep>,
    index_by_id: BTreeMap<String, usize>,
    dependents: Vec<Vec<usize>>,
    topo_order: Vec<usize>,
    completion_seq: u64,
    aborted: bool,
}

impl ToolPlan {
    /// Validates dependencies and acyclicity, then initializes root steps to [`StepStatus::Ready`].
    pub fn new(mut steps: Vec<PlanStep>) -> Result<Self, PlanError> {
        let mut index_by_id = BTreeMap::new();
        for (idx, step) in steps.iter().enumerate() {
            if index_by_id.insert(step.id.clone(), idx).is_some() {
                return Err(PlanError::DuplicateStepId(step.id.clone()));
            }
        }

        let n = steps.len();
        let mut in_degree = vec![0usize; n];
        let mut dependents = vec![Vec::<usize>::new(); n];

        for (idx, step) in steps.iter().enumerate() {
            let mut seen_deps = BTreeSet::new();
            for dep_id in &step.depends_on {
                if dep_id == &step.id {
                    return Err(PlanError::SelfDependency(step.id.clone()));
                }
                let Some(&dep_idx) = index_by_id.get(dep_id) else {
                    return Err(PlanError::UnknownDependency {
                        step_id: step.id.clone(),
                        missing_dep: dep_id.clone(),
                    });
                };
                if seen_deps.insert(dep_idx) {
                    dependents[dep_idx].push(idx);
                    in_degree[idx] += 1;
                }
            }
        }

        // Kahn's topological sort for cycle detection and deterministic ordering.
        let mut queue = VecDeque::new();
        for (idx, &deg) in in_degree.iter().enumerate() {
            if deg == 0 {
                queue.push_back(idx);
            }
        }

        let mut topo_order = Vec::with_capacity(n);
        let mut remaining_in_degree = in_degree.clone();
        while let Some(u) = queue.pop_front() {
            topo_order.push(u);
            for &v in &dependents[u] {
                remaining_in_degree[v] -= 1;
                if remaining_in_degree[v] == 0 {
                    queue.push_back(v);
                }
            }
        }

        if topo_order.len() != n {
            let cycle_nodes: Vec<String> = remaining_in_degree
                .iter()
                .enumerate()
                .filter_map(|(idx, &deg)| (deg > 0).then(|| steps[idx].id.clone()))
                .collect();
            return Err(PlanError::CycleDetected(cycle_nodes));
        }

        // Initialize root steps as Ready and dependent steps as Pending.
        for (idx, step) in steps.iter_mut().enumerate() {
            step.status = if in_degree[idx] == 0 {
                StepStatus::Ready
            } else {
                StepStatus::Pending
            };
            step.retries_used = 0;
            step.last_error = None;
            step.output = None;
            step.completed_seq = None;
        }

        Ok(Self {
            steps,
            index_by_id,
            dependents,
            topo_order,
            completion_seq: 0,
            aborted: false,
        })
    }

    /// Returns all steps in their original insertion order.
    pub fn steps(&self) -> &[PlanStep] {
        &self.steps
    }

    /// Looks up a single step by ID.
    pub fn step(&self, id: &str) -> Option<&PlanStep> {
        self.index_by_id.get(id).map(|&idx| &self.steps[idx])
    }

    /// Returns a deterministic topological ordering of step IDs.
    pub fn topological_order(&self) -> Vec<&str> {
        self.topo_order
            .iter()
            .map(|&idx| self.steps[idx].id.as_str())
            .collect()
    }

    /// Runs Collar capability and user-consent pre-flight checks across every step in the plan.
    pub fn preflight(&self, grant: &CollarGrant) -> PreflightReport {
        let mut issues = Vec::new();
        for step in &self.steps {
            let required = step.effective_rights();
            let missing = grant.missing(&required);
            if !missing.is_empty() {
                issues.push(PreflightIssue::MissingCollarRights {
                    step_id: step.id.clone(),
                    tool: step.tool.clone(),
                    missing,
                });
            }
            if step.needs_consent() {
                issues.push(PreflightIssue::ConsentRequired {
                    step_id: step.id.clone(),
                    tool: step.tool.clone(),
                    effect: step.effect,
                });
            }
        }
        PreflightReport { issues }
    }

    /// Records explicit user consent for one step.
    pub fn grant_consent(&mut self, step_id: &str) -> Result<(), PlanError> {
        let idx = self.lookup_idx(step_id)?;
        self.steps[idx].consent_granted = true;
        Ok(())
    }

    /// Records explicit user consent for all steps that require it.
    pub fn grant_all_consent(&mut self) {
        for step in &mut self.steps {
            if step.effect.requires_consent() {
                step.consent_granted = true;
            }
        }
    }

    /// Returns all currently parallel-eligible steps (`StepStatus::Ready`) when the plan is active.
    pub fn ready_steps(&self) -> Vec<&PlanStep> {
        if self.aborted {
            return Vec::new();
        }
        self.steps
            .iter()
            .filter(|s| s.status == StepStatus::Ready)
            .collect()
    }

    /// Returns currently `Ready` steps that also satisfy Collar rights and user consent.
    pub fn ready_steps_authorized(&self, grant: &CollarGrant) -> Vec<&PlanStep> {
        self.ready_steps()
            .into_iter()
            .filter(|step| {
                grant.missing(&step.effective_rights()).is_empty() && !step.needs_consent()
            })
            .collect()
    }

    /// Transitions a `Ready` step to `Running` after enforcing Collar rights and user consent.
    pub fn start_step(&mut self, step_id: &str, grant: &CollarGrant) -> Result<(), PlanError> {
        if self.aborted {
            return Err(PlanError::PlanAborted);
        }
        let idx = self.lookup_idx(step_id)?;
        let step = &self.steps[idx];
        if step.status != StepStatus::Ready {
            return Err(PlanError::InvalidTransition {
                step_id: step.id.clone(),
                from: step.status,
                action: "start",
            });
        }
        let missing = grant.missing(&step.effective_rights());
        if !missing.is_empty() {
            return Err(PlanError::MissingCollarRights {
                step_id: step.id.clone(),
                missing,
            });
        }
        if step.needs_consent() {
            return Err(PlanError::ConsentRequired {
                step_id: step.id.clone(),
                effect: step.effect,
            });
        }
        self.steps[idx].status = StepStatus::Running;
        Ok(())
    }

    /// Marks a `Running` step as `Done`, records its completion sequence, and promotes newly
    /// unblocked downstream steps from `Pending` to `Ready`.
    ///
    /// Returns the IDs of downstream steps that transitioned to `Ready`.
    pub fn complete_step(
        &mut self,
        step_id: &str,
        output: impl Into<String>,
    ) -> Result<Vec<String>, PlanError> {
        if self.aborted {
            return Err(PlanError::PlanAborted);
        }
        let idx = self.lookup_idx(step_id)?;
        if self.steps[idx].status != StepStatus::Running {
            return Err(PlanError::InvalidTransition {
                step_id: self.steps[idx].id.clone(),
                from: self.steps[idx].status,
                action: "complete",
            });
        }
        self.completion_seq += 1;
        let seq = self.completion_seq;
        let step = &mut self.steps[idx];
        step.status = StepStatus::Done;
        step.output = Some(output.into());
        step.completed_seq = Some(seq);

        let mut newly_ready = Vec::new();
        let candidates = self.dependents[idx].clone();
        for dep_idx in candidates {
            if self.steps[dep_idx].status == StepStatus::Pending
                && self.all_dependencies_done(dep_idx)
            {
                self.steps[dep_idx].status = StepStatus::Ready;
                newly_ready.push(self.steps[dep_idx].id.clone());
            }
        }
        Ok(newly_ready)
    }

    /// Reports a failure on a `Running` step.
    ///
    /// - When `!fatal` and `retries_used < retry_policy.max_retries`, increments `retries_used`,
    ///   moves the step back to `Ready`, and returns [`FailureOutcome::RetryScheduled`] with
    ///   bounded exponential backoff.
    /// - Otherwise marks the step `Failed`, aborts the plan, and rolls back all `Done` steps
    ///   in reverse completion order.
    pub fn fail_step(
        &mut self,
        step_id: &str,
        error: impl Into<String>,
        fatal: bool,
    ) -> Result<FailureOutcome, PlanError> {
        if self.aborted {
            return Err(PlanError::PlanAborted);
        }
        let idx = self.lookup_idx(step_id)?;
        if self.steps[idx].status != StepStatus::Running {
            return Err(PlanError::InvalidTransition {
                step_id: self.steps[idx].id.clone(),
                from: self.steps[idx].status,
                action: "fail",
            });
        }

        let err_msg = error.into();
        let can_retry = !fatal && self.steps[idx].retries_used < self.steps[idx].retry_policy.max_retries;
        if can_retry {
            let step = &mut self.steps[idx];
            step.retries_used += 1;
            let retry_attempt = step.retries_used;
            let max_retries = step.retry_policy.max_retries;
            let backoff_ms = step.retry_policy.backoff_for_attempt(retry_attempt);
            step.last_error = Some(err_msg);
            step.status = StepStatus::Ready;
            return Ok(FailureOutcome::RetryScheduled {
                step_id: step.id.clone(),
                retry_attempt,
                max_retries,
                backoff_ms,
            });
        }

        self.steps[idx].last_error = Some(err_msg);
        self.steps[idx].status = StepStatus::Failed;
        self.aborted = true;

        let rolled_back = self.rollback_completed();
        Ok(FailureOutcome::FatalRolledBack {
            failed_step_id: self.steps[idx].id.clone(),
            rolled_back,
        })
    }

    /// Returns `true` when every step in the plan has reached `StepStatus::Done`.
    pub fn is_complete(&self) -> bool {
        self.steps.iter().all(|s| s.status == StepStatus::Done)
    }

    /// Returns `true` if a fatal failure aborted the plan and triggered rollback.
    pub fn is_aborted(&self) -> bool {
        self.aborted
    }

    fn lookup_idx(&self, step_id: &str) -> Result<usize, PlanError> {
        self.index_by_id
            .get(step_id)
            .copied()
            .ok_or_else(|| PlanError::UnknownStep(step_id.to_string()))
    }

    fn all_dependencies_done(&self, step_idx: usize) -> bool {
        self.steps[step_idx].depends_on.iter().all(|dep_id| {
            self.index_by_id
                .get(dep_id)
                .map(|&i| self.steps[i].status == StepStatus::Done)
                .unwrap_or(false)
        })
    }

    fn rollback_completed(&mut self) -> Vec<RollbackEntry> {
        let mut done_indices: Vec<(u64, usize)> = self
            .steps
            .iter()
            .enumerate()
            .filter_map(|(idx, step)| {
                (step.status == StepStatus::Done)
                    .then(|| (step.completed_seq.unwrap_or(0), idx))
            })
            .collect();
        // Reverse completion order (most recently completed step rolled back first).
        done_indices.sort_by(|a, b| b.0.cmp(&a.0));

        let mut entries = Vec::with_capacity(done_indices.len());
        for (_, idx) in done_indices {
            let step = &mut self.steps[idx];
            step.status = StepStatus::RolledBack;
            entries.push(RollbackEntry {
                step_id: step.id.clone(),
                tool: step.tool.clone(),
                compensation: step.compensation.clone(),
            });
        }
        entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dag_parallel_readiness_and_topological_unblocking() {
        // Diamond DAG:
        //   read_a, read_b (parallel roots) -> merge_c -> summarize_d
        let steps = vec![
            PlanStep::new("read_a", "fs.read", r#"{"path":"a.rs"}"#, ToolEffect::ReadOnly),
            PlanStep::new("read_b", "fs.read", r#"{"path":"b.rs"}"#, ToolEffect::ReadOnly),
            PlanStep::new("merge_c", "fs.write", r#"{"path":"out.rs"}"#, ToolEffect::Write)
                .depends_on(["read_a", "read_b"]),
            PlanStep::new("summarize_d", "notes.format", "{}", ToolEffect::ReadOnly)
                .depends_on(["merge_c"]),
        ];

        let mut plan = ToolPlan::new(steps).expect("valid DAG");
        assert_eq!(
            plan.topological_order(),
            vec!["read_a", "read_b", "merge_c", "summarize_d"]
        );

        let initial_ready: Vec<&str> = plan.ready_steps().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(initial_ready, vec!["read_a", "read_b"]);
        assert_eq!(plan.step("merge_c").unwrap().status, StepStatus::Pending);

        let grant = CollarGrant::local_default();
        plan.grant_consent("merge_c").unwrap();

        // Start both root steps in parallel.
        plan.start_step("read_a", &grant).unwrap();
        plan.start_step("read_b", &grant).unwrap();
        assert!(plan.ready_steps().is_empty());

        // Completing only read_a does not unblock merge_c yet.
        let unblocked = plan.complete_step("read_a", "ok-a").unwrap();
        assert!(unblocked.is_empty());
        assert_eq!(plan.step("merge_c").unwrap().status, StepStatus::Pending);

        // Completing read_b unblocks merge_c.
        let unblocked = plan.complete_step("read_b", "ok-b").unwrap();
        assert_eq!(unblocked, vec!["merge_c"]);
        assert_eq!(plan.step("merge_c").unwrap().status, StepStatus::Ready);

        plan.start_step("merge_c", &grant).unwrap();
        let unblocked = plan.complete_step("merge_c", "merged").unwrap();
        assert_eq!(unblocked, vec!["summarize_d"]);

        plan.start_step("summarize_d", &grant).unwrap();
        plan.complete_step("summarize_d", "done").unwrap();
        assert!(plan.is_complete());
        assert!(!plan.is_aborted());
    }

    #[test]
    fn rejects_cycles_and_self_dependencies() {
        let cyclic = vec![
            PlanStep::new("a", "tool.a", "{}", ToolEffect::ReadOnly).depends_on(["c"]),
            PlanStep::new("b", "tool.b", "{}", ToolEffect::ReadOnly).depends_on(["a"]),
            PlanStep::new("c", "tool.c", "{}", ToolEffect::ReadOnly).depends_on(["b"]),
        ];
        let err = ToolPlan::new(cyclic).unwrap_err();
        match err {
            PlanError::CycleDetected(nodes) => {
                assert_eq!(nodes.len(), 3);
                assert!(nodes.contains(&"a".to_string()));
                assert!(nodes.contains(&"b".to_string()));
                assert!(nodes.contains(&"c".to_string()));
            }
            other => panic!("expected CycleDetected, got {other:?}"),
        }

        let self_dep = vec![
            PlanStep::new("loop", "tool.a", "{}", ToolEffect::ReadOnly).depends_on(["loop"]),
        ];
        assert_eq!(
            ToolPlan::new(self_dep).unwrap_err(),
            PlanError::SelfDependency("loop".into())
        );

        let missing_dep = vec![
            PlanStep::new("x", "tool.x", "{}", ToolEffect::ReadOnly).depends_on(["ghost"]),
        ];
        assert_eq!(
            ToolPlan::new(missing_dep).unwrap_err(),
            PlanError::UnknownDependency {
                step_id: "x".into(),
                missing_dep: "ghost".into(),
            }
        );
    }

    #[test]
    fn collar_preflight_gates_rights_and_user_consent() {
        let steps = vec![
            PlanStep::new("inspect", "fs.read", "{}", ToolEffect::ReadOnly),
            PlanStep::new("graft_pkg", "pkg.graft", "{}", ToolEffect::Write),
            PlanStep::new("fetch_web", "http.get", "{}", ToolEffect::Network),
            PlanStep::new("run_check", "qlue.exec", "{}", ToolEffect::Exec),
        ];

        let mut plan = ToolPlan::new(steps).unwrap();
        // Local-only grant: has Files + Shell, lacks Network.
        let local_grant = CollarGrant::local_default();
        let report = plan.preflight(&local_grant);
        assert!(!report.is_ok());
        assert_eq!(report.missing_rights_steps(), vec!["fetch_web"]);
        assert_eq!(
            report.consent_required_steps(),
            vec!["graft_pkg", "fetch_web", "run_check"]
        );

        // ReadOnly step is immediately authorized without consent.
        let auth: Vec<&str> = plan
            .ready_steps_authorized(&local_grant)
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(auth, vec!["inspect"]);

        // Starting a Write step without consent fails with ConsentRequired.
        assert_eq!(
            plan.start_step("graft_pkg", &local_grant).unwrap_err(),
            PlanError::ConsentRequired {
                step_id: "graft_pkg".into(),
                effect: ToolEffect::Write,
            }
        );

        // Starting a Network step without Network right fails with MissingCollarRights.
        assert_eq!(
            plan.start_step("fetch_web", &local_grant).unwrap_err(),
            PlanError::MissingCollarRights {
                step_id: "fetch_web".into(),
                missing: vec![CollarRight::Network],
            }
        );

        // Granting consent + Network right clears preflight.
        let full_grant = CollarGrant::with_network();
        plan.grant_all_consent();
        assert!(plan.preflight(&full_grant).is_ok());
        assert_eq!(plan.ready_steps_authorized(&full_grant).len(), 4);
    }

    #[test]
    fn bounded_retry_backoff_and_reverse_order_rollback_on_fatal_failure() {
        let policy = RetryPolicy::new(3, 200, 600);
        assert_eq!(policy.backoff_for_attempt(1), 200);
        assert_eq!(policy.backoff_for_attempt(2), 400);
        assert_eq!(policy.backoff_for_attempt(3), 600); // clamped at max_backoff_ms
        assert_eq!(policy.backoff_for_attempt(10), 600);

        let steps = vec![
            PlanStep::new("s1_create", "fs.write", r#"{"path":"a"}"#, ToolEffect::Write)
                .with_compensation(CompensationAction::new(
                    "fs.prune",
                    r#"{"path":"a"}"#,
                    "prune created file a",
                )),
            PlanStep::new("s2_hotswap", "svc.hotswap", r#"{"svc":"ui"}"#, ToolEffect::Exec)
                .depends_on(["s1_create"])
                .with_compensation(CompensationAction::new(
                    "svc.hotswap",
                    r#"{"svc":"ui","rev":"prev"}"#,
                    "restore previous ui service revision",
                )),
            PlanStep::new("s3_verify", "net.probe", "{}", ToolEffect::Network)
                .depends_on(["s2_hotswap"])
                .with_retry(RetryPolicy::new(2, 100, 150)),
        ];

        let mut plan = ToolPlan::new(steps).unwrap();
        let grant = CollarGrant::with_network();
        plan.grant_all_consent();

        plan.start_step("s1_create", &grant).unwrap();
        plan.complete_step("s1_create", "created").unwrap();

        plan.start_step("s2_hotswap", &grant).unwrap();
        plan.complete_step("s2_hotswap", "swapped").unwrap();

        // First transient failure -> retry #1 with 100ms backoff.
        plan.start_step("s3_verify", &grant).unwrap();
        let out1 = plan.fail_step("s3_verify", "timeout 1", false).unwrap();
        assert_eq!(
            out1,
            FailureOutcome::RetryScheduled {
                step_id: "s3_verify".into(),
                retry_attempt: 1,
                max_retries: 2,
                backoff_ms: 100,
            }
        );
        assert_eq!(plan.step("s3_verify").unwrap().status, StepStatus::Ready);

        // Second transient failure -> retry #2 with 150ms (clamped) backoff.
        plan.start_step("s3_verify", &grant).unwrap();
        let out2 = plan.fail_step("s3_verify", "timeout 2", false).unwrap();
        assert_eq!(
            out2,
            FailureOutcome::RetryScheduled {
                step_id: "s3_verify".into(),
                retry_attempt: 2,
                max_retries: 2,
                backoff_ms: 150,
            }
        );

        // Third failure exhausts retry budget -> fatal rollback in reverse completion order.
        plan.start_step("s3_verify", &grant).unwrap();
        let out3 = plan.fail_step("s3_verify", "timeout 3", false).unwrap();
        assert!(plan.is_aborted());
        assert_eq!(plan.step("s3_verify").unwrap().status, StepStatus::Failed);
        assert_eq!(plan.step("s2_hotswap").unwrap().status, StepStatus::RolledBack);
        assert_eq!(plan.step("s1_create").unwrap().status, StepStatus::RolledBack);

        let comp_order: Vec<&str> = out3
            .compensating_actions()
            .iter()
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(comp_order, vec!["s2_hotswap", "s1_create"]);
    }

    #[test]
    fn immediate_fatal_failure_skips_retries_and_rolls_back_parallel_steps_in_completion_order() {
        let steps = vec![
            PlanStep::new("p1", "fs.write", r#"{"path":"1"}"#, ToolEffect::Write)
                .with_compensation(CompensationAction::new("fs.prune", r#"{"path":"1"}"#, "prune 1")),
            PlanStep::new("p2", "fs.write", r#"{"path":"2"}"#, ToolEffect::Write)
                .with_compensation(CompensationAction::new("fs.prune", r#"{"path":"2"}"#, "prune 2")),
            PlanStep::new("final", "qlue.exec", "{}", ToolEffect::Exec)
                .depends_on(["p1", "p2"])
                .with_retry(RetryPolicy::new(5, 100, 1_000)),
        ];

        let mut plan = ToolPlan::new(steps).unwrap();
        let grant = CollarGrant::local_default();
        plan.grant_all_consent();

        // Start both roots in parallel, but complete p2 BEFORE p1.
        plan.start_step("p1", &grant).unwrap();
        plan.start_step("p2", &grant).unwrap();
        plan.complete_step("p2", "ok-2").unwrap();
        plan.complete_step("p1", "ok-1").unwrap();

        plan.start_step("final", &grant).unwrap();
        let outcome = plan.fail_step("final", "unrecoverable permission error", true).unwrap();
        assert!(plan.is_aborted());
        assert_eq!(plan.step("final").unwrap().retries_used, 0);

        // p1 completed after p2, so p1 must be rolled back before p2.
        let rolled: Vec<&str> = outcome
            .compensating_actions()
            .iter()
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(rolled, vec!["p1", "p2"]);
        // Further starts are rejected once aborted.
        assert_eq!(plan.start_step("final", &grant).unwrap_err(), PlanError::PlanAborted);
    }
}
