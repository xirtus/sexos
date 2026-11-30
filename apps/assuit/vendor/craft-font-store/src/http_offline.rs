//! SexOS programs have no network grant for font downloads. The local catalog,
//! bundled indexes, and installed fonts remain available without HTTPS/TLS code.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn new() -> Self { Self::default() }
    pub fn cancel(&self) { self.0.store(true, Ordering::Relaxed); }
    pub fn is_cancelled(&self) -> bool { self.0.load(Ordering::Relaxed) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    pub connect: Duration,
    pub response: Duration,
    pub overall: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self { connect: Duration::from_secs(15), response: Duration::from_secs(30), overall: Duration::from_secs(600) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    #[error("cancelled")]
    Cancelled,
    #[error("the response is larger than {max} bytes")]
    TooLarge { max: u64 },
    #[error("{0}")]
    Failed(String),
}

pub const USER_AGENT: &str = concat!("craft-font-store/", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Debug, Default)]
pub struct Client;

impl Client {
    pub fn new(_timeouts: Timeouts) -> Self { Self }
    pub(crate) fn allowing_http(_timeouts: Timeouts) -> Self { Self }
    pub fn get(&self, _url: &str, _max: u64, cancel: &Cancel, _on_bytes: &mut dyn FnMut(u64)) -> Result<Vec<u8>, FetchError> {
        if cancel.is_cancelled() { Err(FetchError::Cancelled) }
        else { Err(FetchError::Failed("font downloads are unavailable in this SexOS program".into())) }
    }
}
