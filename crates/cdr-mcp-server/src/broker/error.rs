use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum BrokerError {
    #[error("selected local bridge is disconnected")]
    BridgeUnavailable,
    #[error("project scope is unavailable or expired")]
    ProjectUnavailable,
    #[error("project scope is owned by another device")]
    ProjectOwnedByAnotherDevice,
    #[error("session has no active selection")]
    ActiveSelectionMissing,
    #[error("session belongs to a different principal")]
    PrincipalMismatch,
    #[error("local bridge response timed out")]
    ResponseTimeout,
    #[error("local bridge request was cancelled")]
    Cancelled,
    #[error("local operation outcome is unconfirmed; inspect the result before retrying")]
    OutcomeUnknown,
    #[error("local bridge returned no result")]
    MissingResult,
    #[error("local bridge returned the wrong result type")]
    WrongResultType,
    #[error("local bridge operation failed: {0}")]
    RemoteOperation(String),
    #[error("invalid local bridge request: {0}")]
    InvalidRequest(String),
}
