// SPDX-License-Identifier: GPL-3.0-only
//! Patchwork SemVer parser and Graft/Prune dependency resolver.
//!
//! Pure `#![no_std]` + `alloc` module for resolving transitive package
//! dependencies from a catalog and the currently grafted package set:
//! - Parses `SemVer` (`major.minor.patch`) and `VersionReq` (`^`, `~`, `>=`, `>`, `<=`, `<`, `=`, `*`,
//!   plus comma-separated compound constraints).
//! - Computes topologically ordered `GraftPlan`s (dependencies grafted before dependents)
//!   with backtracking version selection, conflict rejection, cycle detection, and atomic
//!   rollback steps.
//! - Computes safe `PrunePlan`s (refusing to prune packages still required by another
//!   grafted package unless `cascade` is enabled, pruning dependents before dependencies,
//!   with atomic rollback steps).

#![allow(dead_code)]

extern crate alloc;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

/// Maximum backtracking steps during constraint resolution to bound worst-case work.
const MAX_RESOLVE_STEPS: usize = 4096;

/// Errors returned while parsing a `SemVer` or `VersionReq`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VersionParseError {
    Empty,
    InvalidFormat,
    InvalidNumber,
    LeadingZero,
    UnknownOperator,
}

impl fmt::Display for VersionParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("empty version string"),
            Self::InvalidFormat => f.write_str("expected major.minor.patch"),
            Self::InvalidNumber => f.write_str("invalid numeric component"),
            Self::LeadingZero => f.write_str("leading zero not allowed in numeric component"),
            Self::UnknownOperator => f.write_str("unknown version requirement operator"),
        }
    }
}

/// Semantic version (`major.minor.patch`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemVer {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl SemVer {
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parses a strict `major.minor.patch` semantic version.
    pub fn parse(input: &str) -> Result<Self, VersionParseError> {
        let s = input.trim();
        if s.is_empty() {
            return Err(VersionParseError::Empty);
        }
        let mut parts = s.split('.');
        let major_s = parts.next().ok_or(VersionParseError::InvalidFormat)?;
        let minor_s = parts.next().ok_or(VersionParseError::InvalidFormat)?;
        let patch_s = parts.next().ok_or(VersionParseError::InvalidFormat)?;
        if parts.next().is_some() {
            return Err(VersionParseError::InvalidFormat);
        }
        Ok(Self {
            major: parse_u32_component(major_s)?,
            minor: parse_u32_component(minor_s)?,
            patch: parse_u32_component(patch_s)?,
        })
    }
}

impl fmt::Display for SemVer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

fn parse_u32_component(s: &str) -> Result<u32, VersionParseError> {
    if s.is_empty() {
        return Err(VersionParseError::InvalidNumber);
    }
    let bytes = s.as_bytes();
    if bytes.len() > 1 && bytes[0] == b'0' {
        return Err(VersionParseError::LeadingZero);
    }
    if !bytes.iter().all(|b| b.is_ascii_digit()) {
        return Err(VersionParseError::InvalidNumber);
    }
    s.parse::<u32>().map_err(|_| VersionParseError::InvalidNumber)
}

/// Comparison operator for a single version comparator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComparatorOp {
    /// Caret (`^1.2.3`): compatible updates not modifying left-most non-zero digit.
    Caret,
    /// Tilde (`~1.2.3`): patch-level updates within the same `major.minor`.
    Tilde,
    /// Greater than or equal (`>=1.0.0`).
    GreaterEq,
    /// Strictly greater than (`>1.0.0`).
    Greater,
    /// Less than or equal (`<=2.0.0`).
    LessEq,
    /// Strictly less than (`<2.0.0`).
    Less,
    /// Exact version (`=2.0.0` or bare `2.0.0`).
    Exact,
    /// Wildcard (`*`): matches any version.
    Any,
}

/// A single version constraint comparator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Comparator {
    pub op: ComparatorOp,
    pub version: SemVer,
}

impl Comparator {
    pub fn parse(input: &str) -> Result<Self, VersionParseError> {
        let s = input.trim();
        if s.is_empty() {
            return Err(VersionParseError::Empty);
        }
        if s == "*" {
            return Ok(Self {
                op: ComparatorOp::Any,
                version: SemVer::new(0, 0, 0),
            });
        }
        let (op, rest) = if let Some(r) = s.strip_prefix(">=") {
            (ComparatorOp::GreaterEq, r)
        } else if let Some(r) = s.strip_prefix("<=") {
            (ComparatorOp::LessEq, r)
        } else if let Some(r) = s.strip_prefix('^') {
            (ComparatorOp::Caret, r)
        } else if let Some(r) = s.strip_prefix('~') {
            (ComparatorOp::Tilde, r)
        } else if let Some(r) = s.strip_prefix('>') {
            (ComparatorOp::Greater, r)
        } else if let Some(r) = s.strip_prefix('<') {
            (ComparatorOp::Less, r)
        } else if let Some(r) = s.strip_prefix('=') {
            if r.starts_with('=') {
                return Err(VersionParseError::UnknownOperator);
            }
            (ComparatorOp::Exact, r)
        } else if s.as_bytes()[0].is_ascii_digit() {
            (ComparatorOp::Exact, s)
        } else {
            return Err(VersionParseError::UnknownOperator);
        };
        let version = SemVer::parse(rest)?;
        Ok(Self { op, version })
    }

    /// Returns `true` if `candidate` satisfies this comparator.
    pub fn matches(&self, candidate: SemVer) -> bool {
        match self.op {
            ComparatorOp::Any => true,
            ComparatorOp::Exact => candidate == self.version,
            ComparatorOp::GreaterEq => candidate >= self.version,
            ComparatorOp::Greater => candidate > self.version,
            ComparatorOp::LessEq => candidate <= self.version,
            ComparatorOp::Less => candidate < self.version,
            ComparatorOp::Caret => {
                if candidate < self.version {
                    return false;
                }
                if self.version.major > 0 {
                    match self.version.major.checked_add(1) {
                        Some(next_major) => candidate < SemVer::new(next_major, 0, 0),
                        None => true,
                    }
                } else if self.version.minor > 0 {
                    match self.version.minor.checked_add(1) {
                        Some(next_minor) => candidate < SemVer::new(0, next_minor, 0),
                        None => candidate.major == 0,
                    }
                } else {
                    match self.version.patch.checked_add(1) {
                        Some(next_patch) => candidate < SemVer::new(0, 0, next_patch),
                        None => candidate.major == 0 && candidate.minor == 0,
                    }
                }
            }
            ComparatorOp::Tilde => {
                if candidate < self.version {
                    return false;
                }
                match self.version.minor.checked_add(1) {
                    Some(next_minor) => candidate < SemVer::new(self.version.major, next_minor, 0),
                    None => candidate.major == self.version.major,
                }
            }
        }
    }
}

impl fmt::Display for Comparator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.op {
            ComparatorOp::Any => f.write_str("*"),
            ComparatorOp::Caret => write!(f, "^{}", self.version),
            ComparatorOp::Tilde => write!(f, "~{}", self.version),
            ComparatorOp::GreaterEq => write!(f, ">={}", self.version),
            ComparatorOp::Greater => write!(f, ">{}", self.version),
            ComparatorOp::LessEq => write!(f, "<={}", self.version),
            ComparatorOp::Less => write!(f, "<{}", self.version),
            ComparatorOp::Exact => write!(f, "={}", self.version),
        }
    }
}

/// Version requirement composed of one or more comma-separated comparators.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionReq {
    pub comparators: Vec<Comparator>,
}

impl VersionReq {
    /// Wildcard requirement matching any version (`*`).
    pub fn any() -> Self {
        Self {
            comparators: vec![Comparator {
                op: ComparatorOp::Any,
                version: SemVer::new(0, 0, 0),
            }],
        }
    }

    /// Parses a version requirement such as `^1.2.3`, `~1.2.3`, `>=1.0.0`, `=2.0.0`, `*`,
    /// or compound forms such as `>=1.0.0, <2.0.0`.
    pub fn parse(input: &str) -> Result<Self, VersionParseError> {
        let s = input.trim();
        if s.is_empty() {
            return Err(VersionParseError::Empty);
        }
        let mut comparators = Vec::new();
        for part in s.split(',') {
            comparators.push(Comparator::parse(part)?);
        }
        Ok(Self { comparators })
    }

    /// Returns `true` if `version` satisfies all comparators in this requirement.
    pub fn matches(&self, version: SemVer) -> bool {
        self.comparators.iter().all(|c| c.matches(version))
    }
}

impl fmt::Display for VersionReq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, c) in self.comparators.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{}", c)?;
        }
        Ok(())
    }
}

/// A dependency edge declared by a package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dependency {
    pub name: String,
    pub req: VersionReq,
}

impl Dependency {
    pub fn new(name: impl Into<String>, req: VersionReq) -> Self {
        Self {
            name: name.into(),
            req,
        }
    }
}

/// A package version entry available in the Patchwork catalog (or currently grafted).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageSpec {
    pub name: String,
    pub version: SemVer,
    pub dependencies: Vec<Dependency>,
}

impl PackageSpec {
    pub fn new(name: impl Into<String>, version: SemVer, dependencies: Vec<Dependency>) -> Self {
        Self {
            name: name.into(),
            version,
            dependencies,
        }
    }
}

/// Reason a dependency resolution or prune planning request failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveError {
    /// A requested or transitively required package does not exist in the catalog or grafted set.
    NotFound { package: String },
    /// No single version of `package` satisfies all active requirements.
    Conflict {
        package: String,
        requirements: Vec<(String, VersionReq)>,
        available: Vec<SemVer>,
    },
    /// A dependency cycle was detected (`path` starts and ends with the repeated package name).
    Cycle { path: Vec<String> },
    /// Attempted to prune a package that is not currently grafted.
    NotGrafted { package: String },
    /// Refused to prune `package` because other grafted packages still require it (pass `cascade = true`).
    RequiredBy {
        package: String,
        dependents: Vec<String>,
    },
    /// Resolver exceeded its bounded backtracking budget.
    SearchLimitExceeded,
}

/// A single forward step in a `GraftPlan`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraftStep {
    /// Graft a newly added package version.
    Graft { name: String, version: SemVer },
    /// Upgrade an already-grafted package to a compatible newer/requested version.
    Upgrade {
        name: String,
        from: SemVer,
        to: SemVer,
    },
}

impl GraftStep {
    pub fn name(&self) -> &str {
        match self {
            Self::Graft { name, .. } | Self::Upgrade { name, .. } => name,
        }
    }

    pub fn target_version(&self) -> SemVer {
        match self {
            Self::Graft { version, .. } => *version,
            Self::Upgrade { to, .. } => *to,
        }
    }
}

/// A single forward step in a `PrunePlan`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PruneStep {
    pub name: String,
    pub version: SemVer,
}

/// An atomic rollback step executed in reverse order if a graft or prune fails mid-flight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RollbackStep {
    /// Prune a package that was newly grafted during the failed transaction.
    Prune { name: String, version: SemVer },
    /// Restore a package version that was upgraded or pruned during the failed transaction.
    Restore { name: String, version: SemVer },
}

/// Error returned when executing a `GraftPlan` or `PrunePlan` fails mid-way and triggers rollback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransactionError<E> {
    pub failed_step: usize,
    pub error: E,
    pub rolled_back: Vec<RollbackStep>,
}

/// Topologically ordered plan to graft one or more packages and their transitive dependencies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraftPlan {
    /// Ordered steps to execute (dependencies before dependents).
    pub steps: Vec<GraftStep>,
    /// Packages already grafted at a compatible version (no action required).
    pub already_grafted: Vec<(String, SemVer)>,
    /// Full rollback sequence if all `steps` were applied and then rolled back.
    pub rollback_steps: Vec<RollbackStep>,
}

impl GraftPlan {
    /// Computes the exact rollback sequence for the first `completed_steps` applied steps.
    pub fn rollback_from(&self, completed_steps: usize) -> Vec<RollbackStep> {
        let count = completed_steps.min(self.steps.len());
        self.steps[..count]
            .iter()
            .rev()
            .map(graft_step_to_rollback)
            .collect()
    }

    /// Executes `steps` atomically; if step `k` fails, runs `rollback` on steps `0..k` in reverse.
    pub fn execute<E, FApply, FRollback>(
        &self,
        mut apply: FApply,
        mut rollback: FRollback,
    ) -> Result<(), TransactionError<E>>
    where
        FApply: FnMut(&GraftStep) -> Result<(), E>,
        FRollback: FnMut(&RollbackStep),
    {
        for (idx, step) in self.steps.iter().enumerate() {
            if let Err(error) = apply(step) {
                let rolled_back = self.rollback_from(idx);
                for rb in &rolled_back {
                    rollback(rb);
                }
                return Err(TransactionError {
                    failed_step: idx,
                    error,
                    rolled_back,
                });
            }
        }
        Ok(())
    }
}

/// Topologically ordered plan to prune one or more grafted packages safely.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrunePlan {
    /// Ordered steps to execute (dependents pruned before their dependencies).
    pub steps: Vec<PruneStep>,
    /// Full rollback sequence (dependencies restored before dependents).
    pub rollback_steps: Vec<RollbackStep>,
}

impl PrunePlan {
    /// Computes the exact rollback sequence for the first `completed_steps` applied prune steps.
    pub fn rollback_from(&self, completed_steps: usize) -> Vec<RollbackStep> {
        let count = completed_steps.min(self.steps.len());
        self.steps[..count]
            .iter()
            .rev()
            .map(prune_step_to_rollback)
            .collect()
    }

    /// Executes prune `steps` atomically; if step `k` fails, restores steps `0..k` in reverse.
    pub fn execute<E, FApply, FRollback>(
        &self,
        mut apply: FApply,
        mut rollback: FRollback,
    ) -> Result<(), TransactionError<E>>
    where
        FApply: FnMut(&PruneStep) -> Result<(), E>,
        FRollback: FnMut(&RollbackStep),
    {
        for (idx, step) in self.steps.iter().enumerate() {
            if let Err(error) = apply(step) {
                let rolled_back = self.rollback_from(idx);
                for rb in &rolled_back {
                    rollback(rb);
                }
                return Err(TransactionError {
                    failed_step: idx,
                    error,
                    rolled_back,
                });
            }
        }
        Ok(())
    }
}

fn graft_step_to_rollback(step: &GraftStep) -> RollbackStep {
    match step {
        GraftStep::Graft { name, version } => RollbackStep::Prune {
            name: name.clone(),
            version: *version,
        },
        GraftStep::Upgrade { name, from, .. } => RollbackStep::Restore {
            name: name.clone(),
            version: *from,
        },
    }
}

fn prune_step_to_rollback(step: &PruneStep) -> RollbackStep {
    RollbackStep::Restore {
        name: step.name.clone(),
        version: step.version,
    }
}

/// Stateful planner holding the known Patchwork catalog and currently grafted packages.
#[derive(Clone, Debug, Default)]
pub struct GraftPlanner {
    catalog: BTreeMap<String, Vec<PackageSpec>>,
    grafted: BTreeMap<String, PackageSpec>,
}

impl GraftPlanner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an available package version in the catalog.
    /// If the same `(name, version)` is already present, it is replaced.
    pub fn add_catalog_package(&mut self, spec: PackageSpec) {
        let entry = self.catalog.entry(spec.name.clone()).or_default();
        if let Some(existing) = entry.iter_mut().find(|p| p.version == spec.version) {
            *existing = spec;
        } else {
            entry.push(spec);
        }
        // Keep highest SemVer first for deterministic preference.
        entry.sort_by(|a, b| b.version.cmp(&a.version));
    }

    /// Registers a currently grafted package.
    pub fn add_grafted_package(&mut self, spec: PackageSpec) {
        self.grafted.insert(spec.name.clone(), spec);
    }

    /// Returns `true` if `name` is currently grafted.
    pub fn is_grafted(&self, name: &str) -> bool {
        self.grafted.contains_key(name)
    }

    /// Returns the currently grafted version of `name`, if any.
    pub fn grafted_version(&self, name: &str) -> Option<SemVer> {
        self.grafted.get(name).map(|p| p.version)
    }

    /// Convenience wrapper to plan grafting a single package matching `req`.
    pub fn plan_graft_one(&self, name: &str, req: VersionReq) -> Result<GraftPlan, ResolveError> {
        self.plan_graft(&[(name, req)])
    }

    /// Resolves transitive dependencies for `roots` against the catalog and currently grafted set.
    ///
    /// Produces a topologically ordered `GraftPlan` (dependencies before dependents), rejecting
    /// missing packages, version conflicts, and dependency cycles.
    pub fn plan_graft(&self, roots: &[(&str, VersionReq)]) -> Result<GraftPlan, ResolveError> {
        let mut constraints: BTreeMap<String, Vec<(String, VersionReq)>> = BTreeMap::new();
        let mut root_names: Vec<String> = Vec::with_capacity(roots.len());

        // Seed constraints from requested roots.
        for (name, req) in roots {
            if !self.has_package(name) {
                return Err(ResolveError::NotFound {
                    package: (*name).to_string(),
                });
            }
            constraints
                .entry((*name).to_string())
                .or_default()
                .push(("<request>".to_string(), req.clone()));
            if !root_names.iter().any(|r| r == name) {
                root_names.push((*name).to_string());
            }
        }

        // Preserve compatibility with already-grafted packages' dependencies.
        // We only constrain packages that are already grafted or get pulled into resolution;
        // existing grafted dependents lock their dependencies' acceptable ranges.
        let mut grafted_dep_constraints: BTreeMap<String, Vec<(String, VersionReq)>> =
            BTreeMap::new();
        for pkg in self.grafted.values() {
            for dep in &pkg.dependencies {
                grafted_dep_constraints
                    .entry(dep.name.clone())
                    .or_default()
                    .push((pkg.name.clone(), dep.req.clone()));
            }
        }

        // If any root is already depended on by a grafted package, seed those constraints too.
        for name in &root_names {
            if let Some(extra) = grafted_dep_constraints.get(name) {
                constraints
                    .entry(name.clone())
                    .or_default()
                    .extend(extra.iter().cloned());
            }
        }

        let mut chosen: BTreeMap<String, PackageSpec> = BTreeMap::new();
        let mut state = SearchState {
            steps: 0,
            last_error: None,
        };

        let solved = self.solve_recursive(
            &mut constraints,
            &grafted_dep_constraints,
            &mut chosen,
            &mut state,
        )?;

        if !solved {
            return Err(state.last_error.unwrap_or(ResolveError::Conflict {
                package: root_names.first().cloned().unwrap_or_default(),
                requirements: Vec::new(),
                available: Vec::new(),
            }));
        }

        // Topologically sort the resolved subgraph reachable from `root_names` and detect cycles.
        let topo_order = topo_sort_with_cycle_check(&root_names, &chosen)?;

        let mut steps = Vec::new();
        let mut already_grafted = Vec::new();

        for name in topo_order {
            let spec = &chosen[&name];
            match self.grafted.get(&name) {
                Some(existing) if existing.version == spec.version => {
                    already_grafted.push((name, spec.version));
                }
                Some(existing) => {
                    steps.push(GraftStep::Upgrade {
                        name,
                        from: existing.version,
                        to: spec.version,
                    });
                }
                None => {
                    steps.push(GraftStep::Graft {
                        name,
                        version: spec.version,
                    });
                }
            }
        }

        let rollback_steps = steps.iter().rev().map(graft_step_to_rollback).collect();

        Ok(GraftPlan {
            steps,
            already_grafted,
            rollback_steps,
        })
    }

    /// Convenience wrapper to plan pruning a single grafted package.
    pub fn plan_prune_one(&self, name: &str, cascade: bool) -> Result<PrunePlan, ResolveError> {
        self.plan_prune(&[name], cascade)
    }

    /// Computes a safe `PrunePlan` for `targets`.
    ///
    /// - If `cascade == false`, refuses with `ResolveError::RequiredBy` if any other grafted
    ///   package outside `targets` still depends on a target.
    /// - If `cascade == true`, transitively includes all grafted dependents and orders them
    ///   so dependents are pruned before their dependencies.
    pub fn plan_prune(&self, targets: &[&str], cascade: bool) -> Result<PrunePlan, ResolveError> {
        let mut prune_set: BTreeSet<String> = BTreeSet::new();
        for &target in targets {
            if !self.grafted.contains_key(target) {
                return Err(ResolveError::NotGrafted {
                    package: target.to_string(),
                });
            }
            prune_set.insert(target.to_string());
        }

        // Build reverse-dependency map among currently grafted packages: dep -> [dependents].
        let mut rev_deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for pkg in self.grafted.values() {
            for dep in &pkg.dependencies {
                if self.grafted.contains_key(&dep.name) {
                    rev_deps
                        .entry(dep.name.clone())
                        .or_default()
                        .push(pkg.name.clone());
                }
            }
        }
        for deps in rev_deps.values_mut() {
            deps.sort();
            deps.dedup();
        }

        if !cascade {
            for pkg in &prune_set {
                if let Some(dependents) = rev_deps.get(pkg) {
                    let blocking: Vec<String> = dependents
                        .iter()
                        .filter(|d| !prune_set.contains(*d))
                        .cloned()
                        .collect();
                    if !blocking.is_empty() {
                        return Err(ResolveError::RequiredBy {
                            package: pkg.clone(),
                            dependents: blocking,
                        });
                    }
                }
            }
        } else {
            // Transitive closure over reverse dependents.
            let mut queue: Vec<String> = prune_set.iter().cloned().collect();
            while let Some(curr) = queue.pop() {
                if let Some(dependents) = rev_deps.get(&curr) {
                    for dep_by in dependents {
                        if prune_set.insert(dep_by.clone()) {
                            queue.push(dep_by.clone());
                        }
                    }
                }
            }
        }

        // Order `prune_set` so dependents are pruned BEFORE their dependencies.
        // `topo_sort_with_cycle_check` yields dependencies before dependents, so reversing it
        // yields dependents before dependencies!
        let roots: Vec<String> = prune_set.iter().cloned().collect();
        let mut subset: BTreeMap<String, PackageSpec> = BTreeMap::new();
        for name in &prune_set {
            let mut spec = self.grafted[name].clone();
            // Only keep dependency edges internal to `prune_set` for ordering.
            spec.dependencies.retain(|d| prune_set.contains(&d.name));
            subset.insert(name.clone(), spec);
        }

        let mut order = topo_sort_with_cycle_check(&roots, &subset)?;
        order.reverse();

        let steps: Vec<PruneStep> = order
            .into_iter()
            .map(|name| PruneStep {
                version: self.grafted[&name].version,
                name,
            })
            .collect();

        let rollback_steps = steps.iter().rev().map(prune_step_to_rollback).collect();

        Ok(PrunePlan {
            steps,
            rollback_steps,
        })
    }

    fn has_package(&self, name: &str) -> bool {
        self.catalog.contains_key(name) || self.grafted.contains_key(name)
    }

    fn candidates_for(&self, name: &str) -> Vec<PackageSpec> {
        let mut out = Vec::new();
        // Prefer currently grafted version first to minimize churn if compatible.
        if let Some(g) = self.grafted.get(name) {
            out.push(g.clone());
        }
        if let Some(list) = self.catalog.get(name) {
            for spec in list {
                if !out.iter().any(|p| p.version == spec.version) {
                    out.push(spec.clone());
                }
            }
        }
        out
    }

    fn solve_recursive(
        &self,
        constraints: &mut BTreeMap<String, Vec<(String, VersionReq)>>,
        grafted_dep_constraints: &BTreeMap<String, Vec<(String, VersionReq)>>,
        chosen: &mut BTreeMap<String, PackageSpec>,
        state: &mut SearchState,
    ) -> Result<bool, ResolveError> {
        state.steps += 1;
        if state.steps > MAX_RESOLVE_STEPS {
            return Err(ResolveError::SearchLimitExceeded);
        }

        // Pick next constrained package not yet chosen (deterministic BTreeMap order).
        let next_pkg = constraints
            .keys()
            .find(|k| !chosen.contains_key(*k))
            .cloned();

        let pkg_name = match next_pkg {
            Some(name) => name,
            None => return Ok(true),
        };

        let all_candidates = self.candidates_for(&pkg_name);
        if all_candidates.is_empty() {
            return Err(ResolveError::NotFound { package: pkg_name });
        }

        let active_reqs = constraints[&pkg_name].clone();
        let matching: Vec<PackageSpec> = all_candidates
            .iter()
            .filter(|spec| active_reqs.iter().all(|(_, req)| req.matches(spec.version)))
            .cloned()
            .collect();

        if matching.is_empty() {
            state.last_error = Some(ResolveError::Conflict {
                package: pkg_name,
                requirements: active_reqs,
                available: all_candidates.iter().map(|c| c.version).collect(),
            });
            return Ok(false);
        }

        for candidate in matching {
            // Check compatibility with any already-chosen dependencies immediately.
            let mut dep_conflict = false;
            for dep in &candidate.dependencies {
                if !self.has_package(&dep.name) {
                    // This candidate cannot be grafted; an older version may still work.
                    state.last_error = Some(ResolveError::NotFound {
                        package: dep.name.clone(),
                    });
                    dep_conflict = true;
                    break;
                }
                if let Some(already) = chosen.get(&dep.name) {
                    if !dep.req.matches(already.version) {
                        let mut reqs = constraints.get(&dep.name).cloned().unwrap_or_default();
                        reqs.push((candidate.name.clone(), dep.req.clone()));
                        state.last_error = Some(ResolveError::Conflict {
                            package: dep.name.clone(),
                            requirements: reqs,
                            available: self
                                .candidates_for(&dep.name)
                                .iter()
                                .map(|c| c.version)
                                .collect(),
                        });
                        dep_conflict = true;
                        break;
                    }
                }
            }
            if dep_conflict {
                continue;
            }

            // Snapshot added constraints so we can backtrack cleanly.
            let mut added_counts: Vec<(String, usize, bool)> = Vec::new();
            for dep in &candidate.dependencies {
                let existed = constraints.contains_key(&dep.name);
                let entry = constraints.entry(dep.name.clone()).or_default();
                let before = entry.len();
                if !existed {
                    if let Some(extra) = grafted_dep_constraints.get(&dep.name) {
                        entry.extend(extra.iter().cloned());
                    }
                }
                entry.push((candidate.name.clone(), dep.req.clone()));
                added_counts.push((dep.name.clone(), entry.len() - before, !existed));
            }

            chosen.insert(pkg_name.clone(), candidate);

            if self.solve_recursive(constraints, grafted_dep_constraints, chosen, state)? {
                return Ok(true);
            }

            // Backtrack.
            chosen.remove(&pkg_name);
            for (dep_name, count, remove_if_empty) in added_counts.into_iter().rev() {
                if let Some(entry) = constraints.get_mut(&dep_name) {
                    let new_len = entry.len().saturating_sub(count);
                    entry.truncate(new_len);
                    if remove_if_empty && entry.is_empty() {
                        constraints.remove(&dep_name);
                    }
                }
            }
        }

        Ok(false)
    }
}

struct SearchState {
    steps: usize,
    last_error: Option<ResolveError>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VisitMark {
    Visiting,
    Visited,
}

/// Post-order DFS topological sort returning dependencies before dependents.
/// Returns `ResolveError::Cycle` with the exact cycle path if any cycle exists.
fn topo_sort_with_cycle_check(
    roots: &[String],
    graph: &BTreeMap<String, PackageSpec>,
) -> Result<Vec<String>, ResolveError> {
    let mut marks: BTreeMap<String, VisitMark> = BTreeMap::new();
    let mut stack: Vec<String> = Vec::new();
    let mut order: Vec<String> = Vec::new();

    for root in roots {
        dfs_visit(root, graph, &mut marks, &mut stack, &mut order)?;
    }
    Ok(order)
}

fn dfs_visit(
    node: &str,
    graph: &BTreeMap<String, PackageSpec>,
    marks: &mut BTreeMap<String, VisitMark>,
    stack: &mut Vec<String>,
    order: &mut Vec<String>,
) -> Result<(), ResolveError> {
    match marks.get(node).copied() {
        Some(VisitMark::Visited) => return Ok(()),
        Some(VisitMark::Visiting) => {
            let start = stack.iter().position(|n| n == node).unwrap_or(0);
            let mut path = stack[start..].to_vec();
            path.push(node.to_string());
            return Err(ResolveError::Cycle { path });
        }
        None => {}
    }

    marks.insert(node.to_string(), VisitMark::Visiting);
    stack.push(node.to_string());

    if let Some(spec) = graph.get(node) {
        let mut dep_names: Vec<&str> = spec.dependencies.iter().map(|d| d.name.as_str()).collect();
        dep_names.sort_unstable();
        dep_names.dedup();
        for dep in dep_names {
            dfs_visit(dep, graph, marks, stack, order)?;
        }
    }

    stack.pop();
    marks.insert(node.to_string(), VisitMark::Visited);
    order.push(node.to_string());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(s: &str) -> VersionReq {
        VersionReq::parse(s).expect("valid version req")
    }

    fn ver(s: &str) -> SemVer {
        SemVer::parse(s).expect("valid semver")
    }

    fn pkg(name: &str, version: &str, deps: &[(&str, &str)]) -> PackageSpec {
        PackageSpec::new(
            name,
            ver(version),
            deps.iter().map(|(n, r)| Dependency::new(*n, req(r))).collect(),
        )
    }

    #[test]
    fn semver_parse_and_ordering() {
        assert_eq!(SemVer::parse("1.2.3"), Ok(SemVer::new(1, 2, 3)));
        assert_eq!(SemVer::parse("0.0.0"), Ok(SemVer::new(0, 0, 0)));
        assert_eq!(SemVer::parse(" 10.20.30 "), Ok(SemVer::new(10, 20, 30)));
        assert_eq!(SemVer::parse(""), Err(VersionParseError::Empty));
        assert_eq!(SemVer::parse("1.2"), Err(VersionParseError::InvalidFormat));
        assert_eq!(
            SemVer::parse("1.2.3.4"),
            Err(VersionParseError::InvalidFormat)
        );
        assert_eq!(
            SemVer::parse("01.2.3"),
            Err(VersionParseError::LeadingZero)
        );
        assert_eq!(
            SemVer::parse("1.2.x"),
            Err(VersionParseError::InvalidNumber)
        );
        assert!(ver("1.2.3") < ver("1.2.4"));
        assert!(ver("1.2.9") < ver("1.3.0"));
        assert!(ver("1.9.9") < ver("2.0.0"));
        assert_eq!(ver("1.2.3").to_string(), "1.2.3");
    }

    #[test]
    fn version_req_caret_tilde_and_operators() {
        // Caret ^1.2.3 -> >=1.2.3, <2.0.0
        let c1 = req("^1.2.3");
        assert!(!c1.matches(ver("1.2.2")));
        assert!(c1.matches(ver("1.2.3")));
        assert!(c1.matches(ver("1.9.9")));
        assert!(!c1.matches(ver("2.0.0")));

        // Caret ^0.2.3 -> >=0.2.3, <0.3.0
        let c0 = req("^0.2.3");
        assert!(!c0.matches(ver("0.2.2")));
        assert!(c0.matches(ver("0.2.3")));
        assert!(c0.matches(ver("0.2.9")));
        assert!(!c0.matches(ver("0.3.0")));

        // Caret ^0.0.3 -> ==0.0.3
        let c00 = req("^0.0.3");
        assert!(c00.matches(ver("0.0.3")));
        assert!(!c00.matches(ver("0.0.4")));

        // Tilde ~1.2.3 -> >=1.2.3, <1.3.0
        let t = req("~1.2.3");
        assert!(!t.matches(ver("1.2.2")));
        assert!(t.matches(ver("1.2.3")));
        assert!(t.matches(ver("1.2.99")));
        assert!(!t.matches(ver("1.3.0")));

        // >=1.0.0
        let ge = req(">=1.0.0");
        assert!(!ge.matches(ver("0.9.9")));
        assert!(ge.matches(ver("1.0.0")));
        assert!(ge.matches(ver("9.0.0")));

        // =2.0.0
        let eq = req("=2.0.0");
        assert!(!eq.matches(ver("1.9.9")));
        assert!(eq.matches(ver("2.0.0")));
        assert!(!eq.matches(ver("2.0.1")));

        // *
        let any = req("*");
        assert!(any.matches(ver("0.0.0")));
        assert!(any.matches(ver("99.88.77")));

        // Compound >=1.0.0, <2.0.0
        let range = req(">=1.0.0, <2.0.0");
        assert!(!range.matches(ver("0.9.9")));
        assert!(range.matches(ver("1.0.0")));
        assert!(range.matches(ver("1.5.2")));
        assert!(!range.matches(ver("2.0.0")));

        // Reject invalid requirements
        assert!(VersionReq::parse("").is_err());
        assert!(VersionReq::parse("==1.0.0").is_err());
        assert!(VersionReq::parse(">=1.0.0,").is_err());
    }

    #[test]
    fn graft_plan_topological_order_and_already_grafted() {
        let mut planner = GraftPlanner::new();
        planner.add_catalog_package(pkg("base", "1.0.0", &[]));
        planner.add_catalog_package(pkg("mid", "1.2.0", &[("base", "^1.0.0")]));
        planner.add_catalog_package(pkg("app", "2.0.0", &[("mid", "^1.0.0"), ("base", ">=1.0.0")]));
        // `base 1.0.0` is already grafted; should not be re-grafted.
        planner.add_grafted_package(pkg("base", "1.0.0", &[]));

        let plan = planner
            .plan_graft_one("app", req("^2.0.0"))
            .expect("plan should succeed");

        assert_eq!(plan.already_grafted, vec![("base".to_string(), ver("1.0.0"))]);
        assert_eq!(
            plan.steps,
            vec![
                GraftStep::Graft {
                    name: "mid".to_string(),
                    version: ver("1.2.0"),
                },
                GraftStep::Graft {
                    name: "app".to_string(),
                    version: ver("2.0.0"),
                },
            ]
        );
        // Rollback order is reverse of graft order (app pruned before mid).
        assert_eq!(
            plan.rollback_steps,
            vec![
                RollbackStep::Prune {
                    name: "app".to_string(),
                    version: ver("2.0.0"),
                },
                RollbackStep::Prune {
                    name: "mid".to_string(),
                    version: ver("1.2.0"),
                },
            ]
        );
    }

    #[test]
    fn graft_plan_diamond_version_narrowing_backtracks() {
        let mut planner = GraftPlanner::new();
        planner.add_catalog_package(pkg("core", "1.2.0", &[]));
        planner.add_catalog_package(pkg("core", "1.1.5", &[]));
        planner.add_catalog_package(pkg("left", "1.0.0", &[("core", "^1.0.0")]));
        planner.add_catalog_package(pkg("right", "1.0.0", &[("core", "~1.1.0")]));
        planner.add_catalog_package(pkg(
            "app",
            "1.0.0",
            &[("left", "^1.0.0"), ("right", "^1.0.0")],
        ));

        let plan = planner
            .plan_graft_one("app", req("*"))
            .expect("backtracking should select core 1.1.5");

        let core_step = plan
            .steps
            .iter()
            .find(|s| s.name() == "core")
            .expect("core step present");
        assert_eq!(core_step.target_version(), ver("1.1.5"));

        // `core` must appear before `left` and `right`, which must appear before `app`.
        let pos = |n: &str| plan.steps.iter().position(|s| s.name() == n).unwrap();
        assert!(pos("core") < pos("left"));
        assert!(pos("core") < pos("right"));
        assert!(pos("left") < pos("app"));
        assert!(pos("right") < pos("app"));
    }

    #[test]
    fn graft_plan_rejects_version_conflict() {
        let mut planner = GraftPlanner::new();
        planner.add_catalog_package(pkg("core", "1.5.0", &[]));
        planner.add_catalog_package(pkg("core", "2.0.0", &[]));
        planner.add_catalog_package(pkg("left", "1.0.0", &[("core", "^1.0.0")]));
        planner.add_catalog_package(pkg("right", "1.0.0", &[("core", "^2.0.0")]));
        planner.add_catalog_package(pkg(
            "app",
            "1.0.0",
            &[("left", "^1.0.0"), ("right", "^1.0.0")],
        ));

        let err = planner
            .plan_graft_one("app", req("*"))
            .expect_err("incompatible core versions must conflict");
        match err {
            ResolveError::Conflict { package, .. } => assert_eq!(package, "core"),
            other => panic!("expected Conflict on core, got {:?}", other),
        }
    }

    #[test]
    fn graft_plan_rejects_conflict_with_existing_grafted_dependent() {
        let mut planner = GraftPlanner::new();
        planner.add_catalog_package(pkg("core", "1.2.0", &[]));
        planner.add_catalog_package(pkg("core", "2.0.0", &[]));
        planner.add_catalog_package(pkg("new-app", "1.0.0", &[("core", "^2.0.0")]));

        planner.add_grafted_package(pkg("core", "1.2.0", &[]));
        planner.add_grafted_package(pkg("old-app", "1.0.0", &[("core", "^1.0.0")]));

        let err = planner
            .plan_graft_one("new-app", req("*"))
            .expect_err("must not break old-app's constraint on core ^1.0.0");
        match err {
            ResolveError::Conflict { package, .. } => assert_eq!(package, "core"),
            other => panic!("expected Conflict on core, got {:?}", other),
        }
    }

    #[test]
    fn graft_plan_allows_safe_upgrade_when_unconstrained() {
        let mut planner = GraftPlanner::new();
        planner.add_catalog_package(pkg("core", "2.1.0", &[]));
        planner.add_catalog_package(pkg("new-app", "1.0.0", &[("core", "^2.0.0")]));
        planner.add_grafted_package(pkg("core", "1.0.0", &[]));

        let plan = planner
            .plan_graft_one("new-app", req("*"))
            .expect("unconstrained core should upgrade safely");

        assert_eq!(
            plan.steps,
            vec![
                GraftStep::Upgrade {
                    name: "core".to_string(),
                    from: ver("1.0.0"),
                    to: ver("2.1.0"),
                },
                GraftStep::Graft {
                    name: "new-app".to_string(),
                    version: ver("1.0.0"),
                },
            ]
        );
        assert_eq!(
            plan.rollback_steps,
            vec![
                RollbackStep::Prune {
                    name: "new-app".to_string(),
                    version: ver("1.0.0"),
                },
                RollbackStep::Restore {
                    name: "core".to_string(),
                    version: ver("1.0.0"),
                },
            ]
        );
    }

    #[test]
    fn a_missing_dependency_backtracks_to_an_older_version() {
        let mut planner = GraftPlanner::new();
        planner.add_catalog_package(pkg("app", "2.0.0", &[("gone", "^1.0.0")]));
        planner.add_catalog_package(pkg("app", "1.0.0", &[]));
        let plan = planner
            .plan_graft_one("app", req("*"))
            .expect("app 1.0.0 needs nothing that is missing");
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].name(), "app");
        assert_eq!(plan.steps[0].target_version(), ver("1.0.0"));

        // With no older version to fall back on, the missing package is named.
        let err = planner.plan_graft_one("app", req("^2.0.0")).expect_err("app 2 needs gone");
        assert_eq!(err, ResolveError::NotFound { package: "gone".to_string() });
    }

    #[test]
    fn graft_plan_rejects_cycles_and_missing_packages() {
        let mut planner = GraftPlanner::new();
        planner.add_catalog_package(pkg("alpha", "1.0.0", &[("beta", "^1.0.0")]));
        planner.add_catalog_package(pkg("beta", "1.0.0", &[("gamma", "^1.0.0")]));
        planner.add_catalog_package(pkg("gamma", "1.0.0", &[("alpha", "^1.0.0")]));

        let err = planner
            .plan_graft_one("alpha", req("*"))
            .expect_err("3-node cycle must be rejected");
        assert_eq!(
            err,
            ResolveError::Cycle {
                path: vec![
                    "alpha".to_string(),
                    "beta".to_string(),
                    "gamma".to_string(),
                    "alpha".to_string(),
                ],
            }
        );

        let err_missing = planner
            .plan_graft_one("nonexistent", req("*"))
            .expect_err("missing package must return NotFound");
        assert_eq!(
            err_missing,
            ResolveError::NotFound {
                package: "nonexistent".to_string(),
            }
        );
    }

    #[test]
    fn prune_plan_refuses_required_without_cascade_and_cascades_in_safe_order() {
        let mut planner = GraftPlanner::new();
        planner.add_grafted_package(pkg("base", "1.0.0", &[]));
        planner.add_grafted_package(pkg("mid", "1.2.0", &[("base", "^1.0.0")]));
        planner.add_grafted_package(pkg("app", "2.0.0", &[("mid", "^1.0.0")]));

        // Without cascade: refused because `mid` requires `base`.
        let err = planner
            .plan_prune_one("base", false)
            .expect_err("pruning required package without cascade must fail");
        assert_eq!(
            err,
            ResolveError::RequiredBy {
                package: "base".to_string(),
                dependents: vec!["mid".to_string()],
            }
        );

        // With cascade: prunes `app`, then `mid`, then `base`.
        let plan = planner
            .plan_prune_one("base", true)
            .expect("cascade prune should succeed");
        assert_eq!(
            plan.steps,
            vec![
                PruneStep {
                    name: "app".to_string(),
                    version: ver("2.0.0"),
                },
                PruneStep {
                    name: "mid".to_string(),
                    version: ver("1.2.0"),
                },
                PruneStep {
                    name: "base".to_string(),
                    version: ver("1.0.0"),
                },
            ]
        );
        // Rollback restores dependencies first: `base`, then `mid`, then `app`.
        assert_eq!(
            plan.rollback_steps,
            vec![
                RollbackStep::Restore {
                    name: "base".to_string(),
                    version: ver("1.0.0"),
                },
                RollbackStep::Restore {
                    name: "mid".to_string(),
                    version: ver("1.2.0"),
                },
                RollbackStep::Restore {
                    name: "app".to_string(),
                    version: ver("2.0.0"),
                },
            ]
        );

        // Pruning a package not grafted returns NotGrafted.
        assert_eq!(
            planner.plan_prune_one("ghost", false),
            Err(ResolveError::NotGrafted {
                package: "ghost".to_string(),
            })
        );
    }

    #[test]
    fn atomic_rollback_on_mid_transaction_failure() {
        let mut planner = GraftPlanner::new();
        planner.add_catalog_package(pkg("base", "2.0.0", &[]));
        planner.add_catalog_package(pkg("mid", "1.0.0", &[("base", "^2.0.0")]));
        planner.add_catalog_package(pkg("app", "1.0.0", &[("mid", "^1.0.0")]));
        planner.add_grafted_package(pkg("base", "1.0.0", &[]));

        let plan = planner.plan_graft_one("app", req("*")).unwrap();
        assert_eq!(plan.steps.len(), 3);

        let mut applied = Vec::new();
        let mut rolled_back = Vec::new();

        // Fail on step 2 (`app`), after `base` (upgrade) and `mid` (graft) succeeded.
        let res = plan.execute(
            |step| {
                if step.name() == "app" {
                    Err("disk full")
                } else {
                    applied.push(step.name().to_string());
                    Ok(())
                }
            },
            |rb| rolled_back.push(rb.clone()),
        );

        let tx_err = res.expect_err("step 2 should fail and trigger rollback");
        assert_eq!(tx_err.failed_step, 2);
        assert_eq!(tx_err.error, "disk full");
        assert_eq!(applied, vec!["base".to_string(), "mid".to_string()]);
        let expected_rb = vec![
            RollbackStep::Prune {
                name: "mid".to_string(),
                version: ver("1.0.0"),
            },
            RollbackStep::Restore {
                name: "base".to_string(),
                version: ver("1.0.0"),
            },
        ];
        assert_eq!(rolled_back, expected_rb);
        assert_eq!(tx_err.rolled_back, expected_rb);
    }

    #[test]
    fn multi_target_prune_and_prune_rollback_on_failure() {
        let mut planner = GraftPlanner::new();
        planner.add_grafted_package(pkg("base", "1.0.0", &[]));
        planner.add_grafted_package(pkg("app", "1.0.0", &[("base", "^1.0.0")]));

        // Specifying both dependent and dependency together without cascade is safe.
        let plan = planner
            .plan_prune(&["base", "app"], false)
            .expect("pruning dependent and dependency together should succeed");
        assert_eq!(
            plan.steps,
            vec![
                PruneStep {
                    name: "app".to_string(),
                    version: ver("1.0.0"),
                },
                PruneStep {
                    name: "base".to_string(),
                    version: ver("1.0.0"),
                },
            ]
        );

        // Fail on step 1 (`base`), verifying `app` is restored.
        let mut restored = Vec::new();
        let tx_err = plan
            .execute(
                |step| {
                    if step.name == "base" {
                        Err("busy")
                    } else {
                        Ok(())
                    }
                },
                |rb| restored.push(rb.clone()),
            )
            .expect_err("step 1 should fail and trigger restore");
        assert_eq!(tx_err.failed_step, 1);
        assert_eq!(
            restored,
            vec![RollbackStep::Restore {
                name: "app".to_string(),
                version: ver("1.0.0"),
            }]
        );
    }

    #[test]
    fn self_cycle_and_u32_max_comparator_bounds() {
        let mut planner = GraftPlanner::new();
        planner.add_catalog_package(pkg("loop", "1.0.0", &[("loop", "^1.0.0")]));
        assert_eq!(
            planner.plan_graft_one("loop", req("*")),
            Err(ResolveError::Cycle {
                path: vec!["loop".to_string(), "loop".to_string()],
            })
        );

        let max_caret = Comparator {
            op: ComparatorOp::Caret,
            version: SemVer::new(u32::MAX, 0, 0),
        };
        assert!(max_caret.matches(SemVer::new(u32::MAX, 1, 0)));
        assert!(!max_caret.matches(SemVer::new(u32::MAX - 1, 9, 9)));

        let max_tilde = Comparator {
            op: ComparatorOp::Tilde,
            version: SemVer::new(1, u32::MAX, 0),
        };
        assert!(max_tilde.matches(SemVer::new(1, u32::MAX, 5)));
        assert!(!max_tilde.matches(SemVer::new(2, 0, 0)));
    }
}
