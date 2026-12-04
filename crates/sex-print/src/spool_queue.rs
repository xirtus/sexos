// SPDX-License-Identifier: GPL-3.0-only
//! Print Job Spooler with priority scheduling, exponential retry backoff on
//! transient printer errors, page-range parsing, and cancellation/history audit.
//!
//! Pure state machine with explicit `now_ms: u64` timestamps — no I/O, `#![no_std]` + `alloc`.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

/// Print job lifecycle state (aligned with RFC 8011 §5.3.7 `job-state`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JobState {
    Pending,
    Processing,
    Held,
    Completed,
    Canceled,
    Aborted,
}

impl JobState {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Canceled | Self::Aborted)
    }

    /// RFC 8011 §5.3.7 `job-state` enum integer value.
    pub fn ipp_enum(self) -> i32 {
        match self {
            Self::Pending => 3,
            Self::Held => 4,
            Self::Processing => 5,
            Self::Canceled => 7,
            Self::Aborted => 8,
            Self::Completed => 9,
        }
    }
}

/// Duplexing / sides selection (`sides` IPP keyword).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum DuplexMode {
    #[default]
    OneSided,
    TwoSidedLongEdge,
    TwoSidedShortEdge,
}

impl DuplexMode {
    pub fn ipp_keyword(self) -> &'static str {
        match self {
            Self::OneSided => "one-sided",
            Self::TwoSidedLongEdge => "two-sided-long-edge",
            Self::TwoSidedShortEdge => "two-sided-short-edge",
        }
    }
}

/// Print color mode (`print-color-mode` IPP keyword).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum ColorMode {
    #[default]
    Auto,
    Monochrome,
    Color,
}

impl ColorMode {
    pub fn ipp_keyword(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Monochrome => "monochrome",
            Self::Color => "color",
        }
    }
}

/// Inclusive 1-based page range (`start..=end`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PageRange {
    pub start: u32,
    pub end: u32,
}

impl PageRange {
    pub fn new(start: u32, end: u32) -> Result<Self, SpoolError> {
        if start == 0 || end == 0 || start > end {
            return Err(SpoolError::InvalidPageRange);
        }
        Ok(Self { start, end })
    }

    pub fn contains(self, page: u32) -> bool {
        page >= self.start && page <= self.end
    }
}

/// Parse a page-range specification such as `"1-3,5,8-10"` into inclusive 1-based ranges.
///
/// Rejects empty strings, empty tokens (`"1,,2"`), zero pages, reversed ranges (`"5-3"`),
/// and non-numeric tokens.
pub fn parse_page_ranges(spec: &str) -> Result<Vec<PageRange>, SpoolError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(SpoolError::InvalidPageRange);
    }

    let mut out = Vec::new();
    for part in trimmed.split(',') {
        let tok = part.trim();
        if tok.is_empty() {
            return Err(SpoolError::InvalidPageRange);
        }
        if let Some((lhs, rhs)) = tok.split_once('-') {
            // Reject multiple hyphens like "1-2-3".
            if rhs.contains('-') {
                return Err(SpoolError::InvalidPageRange);
            }
            let start = lhs
                .trim()
                .parse::<u32>()
                .map_err(|_| SpoolError::InvalidPageRange)?;
            let end = rhs
                .trim()
                .parse::<u32>()
                .map_err(|_| SpoolError::InvalidPageRange)?;
            out.push(PageRange::new(start, end)?);
        } else {
            let page = tok
                .parse::<u32>()
                .map_err(|_| SpoolError::InvalidPageRange)?;
            out.push(PageRange::new(page, page)?);
        }
    }

    Ok(out)
}

/// Expand page ranges into a sorted, deduplicated list of 1-based page numbers,
/// optionally clamped to `max_pages`.
pub fn expand_page_ranges(ranges: &[PageRange], max_pages: Option<u32>) -> Vec<u32> {
    let mut pages = Vec::new();
    for r in ranges {
        let upper = match max_pages {
            Some(limit) => r.end.min(limit),
            None => r.end,
        };
        if r.start <= upper {
            for p in r.start..=upper {
                pages.push(p);
            }
        }
    }
    pages.sort_unstable();
    pages.dedup();
    pages
}

/// Per-job printing options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrintOptions {
    pub duplex: DuplexMode,
    pub color: ColorMode,
    pub copies: u16,
    /// `None` means print all pages.
    pub page_ranges: Option<Vec<PageRange>>,
    pub media: Option<String>,
    pub document_format: String,
}

impl Default for PrintOptions {
    fn default() -> Self {
        Self {
            duplex: DuplexMode::OneSided,
            color: ColorMode::Auto,
            copies: 1,
            page_ranges: None,
            media: None,
            document_format: "application/pdf".to_string(),
        }
    }
}

impl PrintOptions {
    pub fn with_duplex(mut self, duplex: DuplexMode) -> Self {
        self.duplex = duplex;
        self
    }

    pub fn with_color(mut self, color: ColorMode) -> Self {
        self.color = color;
        self
    }

    pub fn with_copies(mut self, copies: u16) -> Result<Self, SpoolError> {
        if copies == 0 {
            return Err(SpoolError::InvalidCopies);
        }
        self.copies = copies;
        Ok(self)
    }

    pub fn with_page_ranges_str(mut self, spec: &str) -> Result<Self, SpoolError> {
        self.page_ranges = Some(parse_page_ranges(spec)?);
        Ok(self)
    }

    pub fn with_media(mut self, media: impl Into<String>) -> Self {
        self.media = Some(media.into());
        self
    }

    pub fn with_document_format(mut self, format: impl Into<String>) -> Self {
        self.document_format = format.into();
        self
    }

    /// Returns true if the given 1-based page number is selected by these options.
    pub fn includes_page(&self, page: u32) -> bool {
        if page == 0 {
            return false;
        }
        match &self.page_ranges {
            None => true,
            Some(ranges) => ranges.iter().any(|r| r.contains(page)),
        }
    }
}

/// Errors returned by spooler operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpoolError {
    InvalidPageRange,
    InvalidCopies,
    InvalidPriority(u8),
    JobNotFound(u64),
    InvalidStateTransition {
        job_id: u64,
        from: JobState,
        expected: &'static str,
    },
}

impl fmt::Display for SpoolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPageRange => write!(f, "invalid page-range specification"),
            Self::InvalidCopies => write!(f, "copies must be at least 1"),
            Self::InvalidPriority(p) => write!(f, "priority {} out of valid range 1..=100", p),
            Self::JobNotFound(id) => write!(f, "print job {} not found", id),
            Self::InvalidStateTransition {
                job_id,
                from,
                expected,
            } => write!(
                f,
                "invalid state transition for job {}: state {:?}, expected {}",
                job_id, from, expected
            ),
        }
    }
}

/// Printer failure classification reported when processing a job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpoolFailure {
    PrinterBusy,
    OutOfPaper,
    PaperJam,
    PrinterOffline,
    MediaEmpty,
    Fatal(String),
}

impl SpoolFailure {
    pub fn is_transient(&self) -> bool {
        !matches!(self, Self::Fatal(_))
    }

    pub fn reason(&self) -> &str {
        match self {
            Self::PrinterBusy => "printer-busy",
            Self::OutOfPaper => "out-of-paper",
            Self::PaperJam => "paper-jam",
            Self::PrinterOffline => "printer-offline",
            Self::MediaEmpty => "media-empty",
            Self::Fatal(msg) => msg.as_str(),
        }
    }
}

/// Exponential retry backoff policy for transient printer errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Maximum number of retries after the initial attempt.
    pub max_retries: u32,
    /// Backoff delay (ms) after the 1st failure; doubles on each subsequent retry.
    pub base_backoff_ms: u64,
    /// Upper cap (ms) on retry backoff delay.
    pub max_backoff_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 5,
            base_backoff_ms: 1_000,
            max_backoff_ms: 60_000,
        }
    }
}

impl RetryPolicy {
    /// Compute exponential backoff delay for 1-based `retry_number` (`1..=max_retries`).
    pub fn backoff_ms(&self, retry_number: u32) -> u64 {
        let shift = retry_number.saturating_sub(1).min(30);
        let mult = 1u64 << shift;
        self.base_backoff_ms
            .saturating_mul(mult)
            .min(self.max_backoff_ms)
    }
}

/// Structured audit event recorded on every job state transition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuditAction {
    Submitted,
    Started { attempt: u32 },
    Held,
    Resumed,
    RetryScheduled {
        retry_number: u32,
        delay_ms: u64,
        reason: String,
    },
    Completed,
    Canceled { reason: String },
    Aborted { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    pub job_id: u64,
    pub timestamp_ms: u64,
    pub from_state: Option<JobState>,
    pub to_state: JobState,
    pub action: AuditAction,
}

/// A single print job managed by [`PrintSpooler`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrintJob {
    pub id: u64,
    pub name: String,
    pub printer_uri: String,
    /// RFC 8011 `job-priority`: 1 (lowest) to 100 (highest).
    pub priority: u8,
    pub state: JobState,
    pub options: PrintOptions,
    pub payload: Vec<u8>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    /// Number of dispatch attempts started so far.
    pub attempts: u32,
    /// Earliest timestamp (ms) when a pending job is eligible for dispatch.
    pub next_retry_at_ms: u64,
    pub last_error: Option<String>,
}

/// Priority-queued print spooler with transient-error backoff and full audit history.
#[derive(Clone, Debug)]
pub struct PrintSpooler {
    active: Vec<PrintJob>,
    history: Vec<PrintJob>,
    audit: Vec<AuditEntry>,
    retry_policy: RetryPolicy,
    next_job_id: u64,
    max_history: usize,
}

impl Default for PrintSpooler {
    fn default() -> Self {
        Self::new(RetryPolicy::default())
    }
}

impl PrintSpooler {
    pub fn new(retry_policy: RetryPolicy) -> Self {
        Self {
            active: Vec::new(),
            history: Vec::new(),
            audit: Vec::new(),
            retry_policy,
            next_job_id: 1,
            max_history: 256,
        }
    }

    pub fn with_max_history(mut self, max_history: usize) -> Self {
        self.max_history = max_history;
        self
    }

    pub fn retry_policy(&self) -> RetryPolicy {
        self.retry_policy
    }

    /// Enqueue a new print job in `Pending` state.
    pub fn submit(
        &mut self,
        name: impl Into<String>,
        printer_uri: impl Into<String>,
        priority: u8,
        options: PrintOptions,
        payload: Vec<u8>,
        now_ms: u64,
    ) -> Result<u64, SpoolError> {
        if options.copies == 0 {
            return Err(SpoolError::InvalidCopies);
        }
        if !(1..=100).contains(&priority) {
            return Err(SpoolError::InvalidPriority(priority));
        }

        let id = self.next_job_id;
        self.next_job_id = self.next_job_id.saturating_add(1);

        let job = PrintJob {
            id,
            name: name.into(),
            printer_uri: printer_uri.into(),
            priority,
            state: JobState::Pending,
            options,
            payload,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            attempts: 0,
            next_retry_at_ms: 0,
            last_error: None,
        };

        self.active.push(job);
        self.audit.push(AuditEntry {
            job_id: id,
            timestamp_ms: now_ms,
            from_state: None,
            to_state: JobState::Pending,
            action: AuditAction::Submitted,
        });

        Ok(id)
    }

    /// Peek at the highest-priority `Pending` job whose backoff window has elapsed.
    pub fn peek_next_ready(&self, now_ms: u64) -> Option<&PrintJob> {
        self.select_next_ready_index(now_ms)
            .map(|idx| &self.active[idx])
    }

    /// Claim the highest-priority ready `Pending` job, transitioning it to `Processing`.
    pub fn next_ready_job(&mut self, now_ms: u64) -> Option<u64> {
        let idx = self.select_next_ready_index(now_ms)?;
        let job = &mut self.active[idx];
        let prev = job.state;
        job.state = JobState::Processing;
        job.attempts = job.attempts.saturating_add(1);
        job.updated_at_ms = now_ms;
        let id = job.id;
        let attempt = job.attempts;

        self.audit.push(AuditEntry {
            job_id: id,
            timestamp_ms: now_ms,
            from_state: Some(prev),
            to_state: JobState::Processing,
            action: AuditAction::Started { attempt },
        });

        Some(id)
    }

    /// Place a `Pending` job on hold (`Pending` -> `Held`).
    pub fn hold_job(&mut self, job_id: u64, now_ms: u64) -> Result<(), SpoolError> {
        let job = self.find_active_mut(job_id)?;
        if job.state != JobState::Pending {
            return Err(SpoolError::InvalidStateTransition {
                job_id,
                from: job.state,
                expected: "Pending",
            });
        }
        job.state = JobState::Held;
        job.updated_at_ms = now_ms;
        self.audit.push(AuditEntry {
            job_id,
            timestamp_ms: now_ms,
            from_state: Some(JobState::Pending),
            to_state: JobState::Held,
            action: AuditAction::Held,
        });
        Ok(())
    }

    /// Release a `Held` job back into the queue (`Held` -> `Pending`).
    pub fn resume_job(&mut self, job_id: u64, now_ms: u64) -> Result<(), SpoolError> {
        let job = self.find_active_mut(job_id)?;
        if job.state != JobState::Held {
            return Err(SpoolError::InvalidStateTransition {
                job_id,
                from: job.state,
                expected: "Held",
            });
        }
        job.state = JobState::Pending;
        job.updated_at_ms = now_ms;
        self.audit.push(AuditEntry {
            job_id,
            timestamp_ms: now_ms,
            from_state: Some(JobState::Held),
            to_state: JobState::Pending,
            action: AuditAction::Resumed,
        });
        Ok(())
    }

    /// Mark a `Processing` job as `Completed` and archive it into history.
    pub fn complete_job(&mut self, job_id: u64, now_ms: u64) -> Result<(), SpoolError> {
        let idx = self.find_active_index(job_id)?;
        if self.active[idx].state != JobState::Processing {
            return Err(SpoolError::InvalidStateTransition {
                job_id,
                from: self.active[idx].state,
                expected: "Processing",
            });
        }
        let mut job = self.active.remove(idx);
        job.state = JobState::Completed;
        job.updated_at_ms = now_ms;
        job.last_error = None;
        self.push_history(job);

        self.audit.push(AuditEntry {
            job_id,
            timestamp_ms: now_ms,
            from_state: Some(JobState::Processing),
            to_state: JobState::Completed,
            action: AuditAction::Completed,
        });
        Ok(())
    }

    /// Report a failure for a `Processing` job.
    ///
    /// Transient failures (printer-busy, out-of-paper, etc.) reschedule the job to `Pending`
    /// with exponential backoff until `retry_policy.max_retries` is exceeded, at which point
    /// the job transitions to `Aborted`. Fatal failures immediately abort the job.
    pub fn report_failure(
        &mut self,
        job_id: u64,
        failure: SpoolFailure,
        now_ms: u64,
    ) -> Result<JobState, SpoolError> {
        let idx = self.find_active_index(job_id)?;
        if self.active[idx].state != JobState::Processing {
            return Err(SpoolError::InvalidStateTransition {
                job_id,
                from: self.active[idx].state,
                expected: "Processing",
            });
        }

        let reason = failure.reason().to_string();
        let retry_number = self.active[idx].attempts;

        if failure.is_transient() && retry_number <= self.retry_policy.max_retries {
            let delay_ms = self.retry_policy.backoff_ms(retry_number);
            let job = &mut self.active[idx];
            job.state = JobState::Pending;
            job.updated_at_ms = now_ms;
            job.next_retry_at_ms = now_ms.saturating_add(delay_ms);
            job.last_error = Some(reason.clone());

            self.audit.push(AuditEntry {
                job_id,
                timestamp_ms: now_ms,
                from_state: Some(JobState::Processing),
                to_state: JobState::Pending,
                action: AuditAction::RetryScheduled {
                    retry_number,
                    delay_ms,
                    reason,
                },
            });
            Ok(JobState::Pending)
        } else {
            let mut job = self.active.remove(idx);
            job.state = JobState::Aborted;
            job.updated_at_ms = now_ms;
            job.last_error = Some(reason.clone());
            self.push_history(job);

            self.audit.push(AuditEntry {
                job_id,
                timestamp_ms: now_ms,
                from_state: Some(JobState::Processing),
                to_state: JobState::Aborted,
                action: AuditAction::Aborted { reason },
            });
            Ok(JobState::Aborted)
        }
    }

    /// Cancel an active (`Pending`, `Processing`, or `Held`) job and archive it to history.
    pub fn cancel_job(
        &mut self,
        job_id: u64,
        reason: impl Into<String>,
        now_ms: u64,
    ) -> Result<(), SpoolError> {
        if let Ok(idx) = self.find_active_index(job_id) {
            let mut job = self.active.remove(idx);
            let prev = job.state;
            let reason_str = reason.into();
            job.state = JobState::Canceled;
            job.updated_at_ms = now_ms;
            job.last_error = Some(reason_str.clone());
            self.push_history(job);

            self.audit.push(AuditEntry {
                job_id,
                timestamp_ms: now_ms,
                from_state: Some(prev),
                to_state: JobState::Canceled,
                action: AuditAction::Canceled { reason: reason_str },
            });
            return Ok(());
        }

        if let Some(hist) = self.history.iter().find(|j| j.id == job_id) {
            return Err(SpoolError::InvalidStateTransition {
                job_id,
                from: hist.state,
                expected: "non-terminal (Pending/Processing/Held)",
            });
        }

        Err(SpoolError::JobNotFound(job_id))
    }

    /// Look up a job across both active queue and archived history.
    pub fn get_job(&self, job_id: u64) -> Option<&PrintJob> {
        self.active
            .iter()
            .chain(self.history.iter())
            .find(|j| j.id == job_id)
    }

    pub fn active_jobs(&self) -> &[PrintJob] {
        &self.active
    }

    pub fn history(&self) -> &[PrintJob] {
        &self.history
    }

    pub fn audit_log(&self) -> &[AuditEntry] {
        &self.audit
    }

    pub fn job_audit(&self, job_id: u64) -> Vec<&AuditEntry> {
        self.audit.iter().filter(|e| e.job_id == job_id).collect()
    }

    pub fn pending_count(&self) -> usize {
        self.active
            .iter()
            .filter(|j| j.state == JobState::Pending)
            .count()
    }

    fn select_next_ready_index(&self, now_ms: u64) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (idx, job) in self.active.iter().enumerate() {
            if job.state != JobState::Pending || job.next_retry_at_ms > now_ms {
                continue;
            }
            best = match best {
                None => Some(idx),
                Some(b_idx) => {
                    let b = &self.active[b_idx];
                    // Higher priority wins; tiebreak by earlier creation, then smaller ID.
                    let better = (job.priority > b.priority)
                        || (job.priority == b.priority && job.created_at_ms < b.created_at_ms)
                        || (job.priority == b.priority
                            && job.created_at_ms == b.created_at_ms
                            && job.id < b.id);
                    if better {
                        Some(idx)
                    } else {
                        Some(b_idx)
                    }
                }
            };
        }
        best
    }

    fn find_active_index(&self, job_id: u64) -> Result<usize, SpoolError> {
        self.active
            .iter()
            .position(|j| j.id == job_id)
            .ok_or(SpoolError::JobNotFound(job_id))
    }

    fn find_active_mut(&mut self, job_id: u64) -> Result<&mut PrintJob, SpoolError> {
        let idx = self.find_active_index(job_id)?;
        Ok(&mut self.active[idx])
    }

    fn push_history(&mut self, job: PrintJob) {
        if self.max_history == 0 {
            return;
        }
        if self.history.len() >= self.max_history {
            self.history.remove(0);
        }
        self.history.push(job);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parse_page_ranges_valid_and_invalid() {
        let ranges = parse_page_ranges("1-3,5,8-10").expect("valid range spec");
        assert_eq!(
            ranges,
            vec![
                PageRange { start: 1, end: 3 },
                PageRange { start: 5, end: 5 },
                PageRange { start: 8, end: 10 },
            ]
        );
        assert_eq!(
            expand_page_ranges(&ranges, None),
            vec![1, 2, 3, 5, 8, 9, 10]
        );
        assert_eq!(expand_page_ranges(&ranges, Some(9)), vec![1, 2, 3, 5, 8, 9]);

        // Whitespace tolerance and deduplication
        let messy = parse_page_ranges(" 2 - 4 , 3 , 1 ").unwrap();
        assert_eq!(expand_page_ranges(&messy, None), vec![1, 2, 3, 4]);

        // Options integration
        let opts = PrintOptions::default()
            .with_duplex(DuplexMode::TwoSidedLongEdge)
            .with_color(ColorMode::Color)
            .with_copies(3)
            .unwrap()
            .with_page_ranges_str("1-3,5,8-10")
            .unwrap();
        assert!(opts.includes_page(2));
        assert!(opts.includes_page(5));
        assert!(!opts.includes_page(4));
        assert!(!opts.includes_page(0));
        assert_eq!(opts.duplex.ipp_keyword(), "two-sided-long-edge");
        assert_eq!(opts.color.ipp_keyword(), "color");

        // Invalid specs
        for bad in ["", "   ", "0", "0-3", "5-3", "1,,2", "1-2-3", "abc", "1-"] {
            assert_eq!(
                parse_page_ranges(bad),
                Err(SpoolError::InvalidPageRange),
                "spec {:?} should fail",
                bad
            );
        }
    }

    #[test]
    fn spooler_priority_queue_ordering_and_hold_resume() {
        let mut spool = PrintSpooler::default();
        let low = spool
            .submit("low", "ipp://p/ipp/print", 20, PrintOptions::default(), vec![1], 100)
            .unwrap();
        let high = spool
            .submit("high", "ipp://p/ipp/print", 90, PrintOptions::default(), vec![2], 101)
            .unwrap();
        let mid_a = spool
            .submit("mid-a", "ipp://p/ipp/print", 50, PrintOptions::default(), vec![3], 102)
            .unwrap();
        let mid_b = spool
            .submit("mid-b", "ipp://p/ipp/print", 50, PrintOptions::default(), vec![4], 103)
            .unwrap();

        // Hold the highest-priority job -> mid_a should dispatch first.
        spool.hold_job(high, 105).unwrap();
        assert_eq!(spool.get_job(high).unwrap().state, JobState::Held);
        assert_eq!(spool.next_ready_job(110), Some(mid_a));

        // Resume high -> high should dispatch ahead of mid_b and low.
        spool.resume_job(high, 115).unwrap();
        assert_eq!(spool.next_ready_job(120), Some(high));
        assert_eq!(spool.next_ready_job(125), Some(mid_b));
        assert_eq!(spool.next_ready_job(130), Some(low));
        assert_eq!(spool.next_ready_job(135), None);

        spool.complete_job(high, 140).unwrap();
        assert_eq!(spool.get_job(high).unwrap().state, JobState::Completed);
        assert_eq!(spool.history().len(), 1);
    }

    #[test]
    fn spooler_transient_retry_backoff_and_exhaustion_abort() {
        let policy = RetryPolicy {
            max_retries: 2,
            base_backoff_ms: 1_000,
            max_backoff_ms: 10_000,
        };
        let mut spool = PrintSpooler::new(policy);
        let id = spool
            .submit("doc.pdf", "ipp://p/ipp/print", 50, PrintOptions::default(), vec![0x25], 0)
            .unwrap();

        // Attempt 1 -> PrinterBusy -> retry 1 scheduled for t=1000ms
        assert_eq!(spool.next_ready_job(0), Some(id));
        let st = spool.report_failure(id, SpoolFailure::PrinterBusy, 100).unwrap();
        assert_eq!(st, JobState::Pending);
        assert_eq!(spool.next_ready_job(500), None); // still in backoff
        assert_eq!(spool.next_ready_job(1_099), None);

        // Attempt 2 at t=1100 -> OutOfPaper -> retry 2 scheduled with 2000ms backoff (t=3100)
        assert_eq!(spool.next_ready_job(1_100), Some(id));
        let st = spool.report_failure(id, SpoolFailure::OutOfPaper, 1_100).unwrap();
        assert_eq!(st, JobState::Pending);
        assert_eq!(spool.next_ready_job(3_099), None);

        // Attempt 3 at t=3100 -> PrinterBusy -> exceeds max_retries (2) -> Aborted
        assert_eq!(spool.next_ready_job(3_100), Some(id));
        let st = spool.report_failure(id, SpoolFailure::PrinterBusy, 3_200).unwrap();
        assert_eq!(st, JobState::Aborted);
        assert_eq!(spool.active_jobs().len(), 0);
        assert_eq!(spool.history().len(), 1);
        assert_eq!(spool.get_job(id).unwrap().state, JobState::Aborted);

        // Verify audit trail recorded Submitted + 3 Started + 2 RetryScheduled + Aborted = 7 entries
        let trail = spool.job_audit(id);
        assert_eq!(trail.len(), 7);
        assert!(matches!(trail.last().unwrap().action, AuditAction::Aborted { .. }));
    }

    #[test]
    fn spooler_cancel_and_fatal_abort_audit() {
        let mut spool = PrintSpooler::default();
        let j1 = spool
            .submit("cancel-me", "ipp://p/ipp/print", 50, PrintOptions::default(), vec![1], 10)
            .unwrap();
        let j2 = spool
            .submit("fatal-doc", "ipp://p/ipp/print", 50, PrintOptions::default(), vec![2], 11)
            .unwrap();

        // Cancel j1 while Processing
        assert_eq!(spool.next_ready_job(20), Some(j1));
        spool.cancel_job(j1, "user requested cancel", 25).unwrap();
        assert_eq!(spool.get_job(j1).unwrap().state, JobState::Canceled);

        // Re-canceling an already terminal job fails cleanly
        assert!(matches!(
            spool.cancel_job(j1, "again", 30),
            Err(SpoolError::InvalidStateTransition {
                from: JobState::Canceled,
                ..
            })
        ));

        // Fatal error on j2 aborts immediately without retry
        assert_eq!(spool.next_ready_job(30), Some(j2));
        let st = spool
            .report_failure(j2, SpoolFailure::Fatal("unsupported-format".into()), 35)
            .unwrap();
        assert_eq!(st, JobState::Aborted);
        assert_eq!(spool.history().len(), 2);

        let j1_audit = spool.job_audit(j1);
        assert_eq!(j1_audit.len(), 3); // Submitted -> Started -> Canceled
        assert!(matches!(
            &j1_audit[2].action,
            AuditAction::Canceled { reason } if reason == "user requested cancel"
        ));
    }
}
