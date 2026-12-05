// SPDX-License-Identifier: GPL-3.0-only
//! Background job table (`JobTable`) and directory stack (`DirStack`) for Spindle.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::host::{JobId, JobInfo, JobState};
use crate::value::{Record, Value};

/// Manages background jobs and their lifecycle states (`Running`, `Stopped`, `Done(i32)`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct JobTable {
    entries: Vec<JobInfo>,
    next_id: JobId,
}

impl JobTable {
    pub fn new() -> Self {
        Self { entries: Vec::new(), next_id: 1 }
    }

    /// Allocates the next job ID and inserts a new `Running` job.
    pub fn add(&mut self, command: impl Into<String>) -> JobId {
        let id = self.next_id.max(1);
        self.next_id = id + 1;
        self.entries.push(JobInfo { id, command: command.into(), state: JobState::Running });
        id
    }

    /// Inserts an explicit [`JobInfo`], advancing the next ID past `info.id`.
    pub fn insert(&mut self, info: JobInfo) {
        if info.id >= self.next_id {
            self.next_id = info.id + 1;
        }
        if let Some(existing) = self.entries.iter_mut().find(|j| j.id == info.id) {
            *existing = info;
        } else {
            self.entries.push(info);
        }
    }

    pub fn get(&self, id: JobId) -> Option<&JobInfo> {
        self.entries.iter().find(|j| j.id == id)
    }

    pub fn get_mut(&mut self, id: JobId) -> Option<&mut JobInfo> {
        self.entries.iter_mut().find(|j| j.id == id)
    }

    pub fn list(&self) -> &[JobInfo] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of jobs currently `Running` or `Stopped`.
    pub fn active_count(&self) -> usize {
        self.entries.iter().filter(|j| !matches!(j.state, JobState::Done(_))).count()
    }

    /// Most recently added job that is `Running` or `Stopped`.
    pub fn most_recent_active(&self) -> Option<JobId> {
        self.entries
            .iter()
            .rev()
            .find(|j| !matches!(j.state, JobState::Done(_)))
            .map(|j| j.id)
    }

    /// Most recently added `Stopped` job (used by bare `bg`).
    pub fn most_recent_stopped(&self) -> Option<JobId> {
        self.entries
            .iter()
            .rev()
            .find(|j| matches!(j.state, JobState::Stopped))
            .map(|j| j.id)
    }

    /// Transitions a `Running` job to `Stopped`.
    pub fn stop(&mut self, id: JobId) -> Result<(), String> {
        match self.get_mut(id) {
            Some(j) => match j.state {
                JobState::Running => {
                    j.state = JobState::Stopped;
                    Ok(())
                }
                JobState::Stopped => Ok(()),
                JobState::Done(_) => Err(String::from("it has already ended")),
            },
            None => Err(String::from("no such job")),
        }
    }

    /// Resumes a `Stopped` job in the background (`Running`).
    pub fn resume_bg(&mut self, id: JobId) -> Result<(), String> {
        match self.get_mut(id) {
            Some(j) => match j.state {
                JobState::Stopped => {
                    j.state = JobState::Running;
                    Ok(())
                }
                JobState::Running => Ok(()),
                JobState::Done(_) => Err(String::from("it has already ended")),
            },
            None => Err(String::from("no such job")),
        }
    }

    /// Brings a `Running` or `Stopped` job to the foreground (resuming it if stopped).
    pub fn foreground(&mut self, id: JobId) -> Result<(), String> {
        match self.get_mut(id) {
            Some(j) => match j.state {
                JobState::Running | JobState::Stopped => {
                    j.state = JobState::Running;
                    Ok(())
                }
                JobState::Done(_) => Err(String::from("it has already ended")),
            },
            None => Err(String::from("no such job")),
        }
    }

    /// Marks a job as completed with `exit_code`.
    pub fn complete(&mut self, id: JobId, exit_code: i32) -> Result<(), String> {
        match self.get_mut(id) {
            Some(j) => {
                j.state = JobState::Done(exit_code);
                Ok(())
            }
            None => Err(String::from("no such job")),
        }
    }

    /// Terminates a job with exit code `-9`.
    pub fn kill(&mut self, id: JobId) -> Result<(), String> {
        self.complete(id, -9)
    }

    /// Removes and returns all `Done(_)` jobs from the table.
    pub fn prune_done(&mut self) -> Vec<JobInfo> {
        let mut done = Vec::new();
        let mut keep = Vec::new();
        for j in self.entries.drain(..) {
            if matches!(j.state, JobState::Done(_)) {
                done.push(j);
            } else {
                keep.push(j);
            }
        }
        self.entries = keep;
        done
    }

    /// Formats the table as Spindle structured records (`id`, `command`, `state`).
    pub fn to_records(&self) -> Vec<Value> {
        self.entries
            .iter()
            .map(|j| {
                let state = match j.state {
                    JobState::Running => String::from("running"),
                    JobState::Stopped => String::from("stopped"),
                    JobState::Done(code) => format!("done ({})", code),
                };
                Value::Record(
                    Record::new()
                        .with("id", Value::Int(j.id as i64))
                        .with("command", Value::String(j.command.clone()))
                        .with("state", Value::String(state)),
                )
            })
            .collect()
    }
}

/// Directory stack and previous-directory tracker (`pushd`, `popd`, `dirs`, `cd -`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirStack {
    /// Saved directories pushed by `pushd` (top of stack is the last element).
    stack: Vec<String>,
    /// Previous working directory for `cd -`.
    prev_dir: Option<String>,
}

impl DirStack {
    pub fn new() -> Self {
        Self { stack: Vec::new(), prev_dir: None }
    }

    /// The previous working directory (for `cd -`), if any.
    pub fn prev_dir(&self) -> Option<&str> {
        self.prev_dir.as_deref()
    }

    /// Records the directory being left during `cd`.
    pub fn record_cd(&mut self, old_cwd: String) {
        self.prev_dir = Some(old_cwd);
    }

    /// Pushes `old_cwd` onto the stack and records it as the previous directory.
    pub fn push(&mut self, old_cwd: String) {
        self.prev_dir = Some(old_cwd.clone());
        self.stack.push(old_cwd);
    }

    /// Pops the top directory from the stack and records `current_cwd` as previous directory.
    pub fn pop(&mut self, current_cwd: String) -> Option<String> {
        let target = self.stack.pop()?;
        self.prev_dir = Some(current_cwd);
        Some(target)
    }

    /// Peeks the top saved directory without removing it.
    pub fn top(&self) -> Option<&str> {
        self.stack.last().map(String::as_str)
    }

    /// Returns `[current_cwd, top_of_stack, ..., bottom_of_stack]` in standard `dirs` order.
    pub fn entries(&self, current_cwd: &str) -> Vec<String> {
        let mut out = Vec::with_capacity(self.stack.len() + 1);
        out.push(String::from(current_cwd));
        for dir in self.stack.iter().rev() {
            out.push(dir.clone());
        }
        out
    }

    /// Number of saved directories on the stack (excluding current working directory).
    pub fn len(&self) -> usize {
        self.stack.len()
    }

    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    /// Clears saved stack entries (leaves `prev_dir` untouched).
    pub fn clear(&mut self) {
        self.stack.clear();
    }
}
