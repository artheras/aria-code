//! Tool-batch state contracts. Started/preflight records without a durable result
//! are uncertain, never evidence that an operation is safe to replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallState {
    Pending,
    Preflight,
    Started,
    Completed,
    Blocked,
}
impl CallState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Preflight => "preflight",
            Self::Started => "started",
            Self::Completed => "completed",
            Self::Blocked => "blocked",
        }
    }
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "pending" => Ok(Self::Pending),
            "preflight" => Ok(Self::Preflight),
            "started" => Ok(Self::Started),
            "completed" => Ok(Self::Completed),
            "blocked" => Ok(Self::Blocked),
            _ => Err("Unknown execution call state".into()),
        }
    }
    pub fn outcome(self) -> &'static str {
        match self {
            Self::Pending => "not_dispatched",
            Self::Preflight | Self::Started => "unknown",
            Self::Completed => "result_recorded",
            Self::Blocked => "blocked",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchStatus {
    Running,
    Completed,
    Cancelled,
    Failed,
    Interrupted,
}
impl BatchStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
        }
    }
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "running" => Ok(Self::Running),
            "completed" => Ok(Self::Completed),
            "cancelled" => Ok(Self::Cancelled),
            "failed" => Ok(Self::Failed),
            "interrupted" => Ok(Self::Interrupted),
            _ => Err("Unknown execution batch status".into()),
        }
    }
}

pub const MAX_CALLS: usize = 1024;
#[derive(Debug, Clone)]
pub struct BatchLedger {
    status: BatchStatus,
    calls: Vec<CallState>,
}
impl BatchLedger {
    pub fn new(count: usize) -> Result<Self, String> {
        if count == 0 || count > MAX_CALLS {
            return Err("Execution batch must contain 1..1024 calls".into());
        }
        Ok(Self {
            status: BatchStatus::Running,
            calls: vec![CallState::Pending; count],
        })
    }
    pub fn status(&self) -> BatchStatus {
        self.status
    }
    pub fn calls(&self) -> &[CallState] {
        &self.calls
    }
    pub fn transition(&mut self, index: usize, next: CallState) -> Result<(), String> {
        if self.status != BatchStatus::Running {
            return Err("Execution batch is terminal".into());
        }
        let current = self
            .calls
            .get_mut(index)
            .ok_or("Unknown execution call index")?;
        if !matches!(
            (*current, next),
            (CallState::Pending, CallState::Preflight)
                | (
                    CallState::Preflight,
                    CallState::Started | CallState::Blocked
                )
                | (CallState::Started, CallState::Completed)
        ) {
            return Err("Invalid execution call transition".into());
        }
        *current = next;
        Ok(())
    }
    pub fn finish(&mut self, status: BatchStatus) -> Result<(), String> {
        if self.status != BatchStatus::Running || status == BatchStatus::Running {
            return Err("Invalid execution batch transition".into());
        }
        if status == BatchStatus::Completed
            && self
                .calls
                .iter()
                .any(|state| !matches!(state, CallState::Completed | CallState::Blocked))
        {
            return Err("Cannot complete a batch with unresolved calls".into());
        }
        self.status = status;
        Ok(())
    }
}
