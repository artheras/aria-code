//! Cooperative execution cancellation shared by hosts. Cancellation is monotonic:
//! clones observe the same request; a new turn must allocate a fresh token.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Debug, Clone, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled")
    }
}
impl std::error::Error for Cancelled {}
impl From<Cancelled> for String {
    fn from(value: Cancelled) -> Self {
        value.to_string()
    }
}

pub fn ensure_running(cancel_requested: bool) -> Result<(), Cancelled> {
    if cancel_requested {
        Err(Cancelled)
    } else {
        Ok(())
    }
}

impl CancellationToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    pub fn check(&self) -> Result<(), Cancelled> {
        ensure_running(self.is_cancelled())
    }
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.0)
    }
}
