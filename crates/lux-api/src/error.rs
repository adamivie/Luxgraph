//! The API error model (01 §21). JSON-RPC error object:
//! `{ code: <int>, message: <human>, data: <LuxError JSON> }`.

use lux_commands::AnyId as Ulid;
use lux_commands::{CmdError, ValidationReason};
use lux_core::Diagnostic;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use specta_typescript::{Number, Unknown};

use crate::proto::{LuxErrorData, RpcErrorObject};
use crate::wire;

/// Conflict detail (01 §14.2).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ConflictDetail {
    /// `base_rev` precondition failed.
    Rev {
        /// Envelope base.
        #[specta(type = Number)]
        base: u64,
        /// Current.
        #[specta(type = Number)]
        current: u64,
    },
    /// Scoped undo / txn abort blocked.
    Undo {
        /// Blocking undo entries.
        #[specta(type = Vec<Number>)]
        blocking: Vec<u64>,
    },
    /// Gesture preempted / path owned by another client.
    Gesture {
        /// Path.
        path: String,
    },
    /// The request names a topology (or geometry) version other than the installed table's
    /// (`stage.emitters {topo}`, `stage.pixel_geometry {topo, geom}`).
    Stage {
        /// Version the client expected.
        #[specta(type = Number)]
        expected: u64,
        /// Installed version.
        #[specta(type = Number)]
        current: u64,
    },
}

/// API error (01 §21).
#[derive(
    Clone, Debug, PartialEq, Serialize, Deserialize, thiserror::Error, specta::Type, JsonSchema,
)]
#[serde(tag = "code")]
#[non_exhaustive]
pub enum LuxError {
    /// -32700 / 400.
    #[error("parse error: {message}")]
    ParseError {
        /// Detail.
        message: String,
    },
    /// -32600 / 400.
    #[error("invalid request: {message}")]
    InvalidRequest {
        /// Detail.
        message: String,
    },
    /// -32601 / 404.
    #[error("method not found: {method}")]
    MethodNotFound {
        /// Method.
        method: String,
    },
    /// -32602 / 400.
    #[error("invalid params: {message}")]
    InvalidParams {
        /// Detail.
        message: String,
        /// JSON pointer into params.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
    },
    /// -32603 / 500.
    #[error("internal error {incident}: {message}")]
    Internal {
        /// Detail.
        message: String,
        /// Incident id (logged with full context).
        #[specta(type = String)]
        #[schemars(with = "String")]
        incident: Ulid,
    },
    /// -32001 / 401.
    #[error("unauthorized")]
    Unauthorized,
    /// -32002 / 403.
    #[error("forbidden: requires {permission}")]
    Forbidden {
        /// Missing permission.
        permission: String,
    },
    /// -32004 / 404.
    #[error("{what} {id} not found")]
    NotFound {
        /// Kind of thing.
        what: String,
        /// Id.
        id: String,
    },
    /// -32009 / 409.
    #[error("conflict")]
    Conflict {
        /// Detail.
        detail: ConflictDetail,
    },
    /// -32010 / 422.
    #[error("command {index} failed validation: {reason}")]
    ValidationFailed {
        /// Command index.
        index: u32,
        /// Reason (`{reason: "no_such_path", …}`).
        #[specta(type = Unknown)]
        #[schemars(with = "serde_json::Value")]
        reason: ValidationReason,
    },
    /// -32011 / 503. Also returned when C5 is full.
    #[error(
        "busy, retry after {retry_after_ms} ms{}",
        message.as_deref().map(|m| format!(": {m}")).unwrap_or_default()
    )]
    Busy {
        /// Retry hint.
        retry_after_ms: u32,
        /// What is busy, with names (e.g. "every preview slot of this session is in use (8 of
        /// 8)"; A2 deviation 11). Absent for plain back-pressure.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// -32012 / 423.
    #[error("show lock is on")]
    ShowLocked,
    /// -32013 / 426.
    #[error("protocol version mismatch")]
    VersionMismatch {
        /// Supported majors.
        supported: Vec<u32>,
    },
    /// -32014 / 409.
    #[error("project locked by pid {by_pid} on {host}")]
    ProjectLocked {
        /// Pid.
        by_pid: u32,
        /// Host.
        host: String,
    },
    /// -32015 / 202.
    #[error("approval required")]
    ApprovalRequired {
        /// Request id.
        #[specta(type = String)]
        #[schemars(with = "String")]
        request: Ulid,
    },
    /// -32016 / 403.
    #[error("approval denied")]
    ApprovalDenied,
    /// -32017 / 403.
    #[error("approval timed out")]
    ApprovalTimeout,
    /// -32018 / 403.
    #[error("approval unavailable")]
    ApprovalUnavailable,
    /// -32020 / 422.
    #[error("load failed: {message}")]
    LoadFailed {
        /// Detail.
        message: String,
        /// Diagnostics.
        #[specta(type = Vec<wire::Diagnostic>)]
        #[schemars(with = "Vec<wire::Diagnostic>")]
        diagnostics: Vec<Diagnostic>,
    },
    /// -32029 / 429.
    #[error("rate limited, retry after {retry_after_ms} ms")]
    RateLimited {
        /// Retry hint.
        retry_after_ms: u32,
    },
}

impl LuxError {
    /// JSON-RPC error code.
    #[must_use]
    pub const fn rpc_code(&self) -> i32 {
        match self {
            Self::ParseError { .. } => -32700,
            Self::InvalidRequest { .. } => -32600,
            Self::MethodNotFound { .. } => -32601,
            Self::InvalidParams { .. } => -32602,
            Self::Internal { .. } => -32603,
            Self::Unauthorized => -32001,
            Self::Forbidden { .. } => -32002,
            Self::NotFound { .. } => -32004,
            Self::Conflict { .. } => -32009,
            Self::ValidationFailed { .. } => -32010,
            Self::Busy { .. } => -32011,
            Self::ShowLocked => -32012,
            Self::VersionMismatch { .. } => -32013,
            Self::ProjectLocked { .. } => -32014,
            Self::ApprovalRequired { .. } => -32015,
            Self::ApprovalDenied => -32016,
            Self::ApprovalTimeout => -32017,
            Self::ApprovalUnavailable => -32018,
            Self::LoadFailed { .. } => -32020,
            Self::RateLimited { .. } => -32029,
        }
    }

    /// HTTP status for REST (01 §11).
    #[must_use]
    pub const fn http_status(&self) -> u16 {
        match self {
            Self::ParseError { .. }
            | Self::InvalidRequest { .. }
            | Self::InvalidParams { .. }
            | Self::VersionMismatch { .. } => 400,
            Self::MethodNotFound { .. } | Self::NotFound { .. } => 404,
            Self::Internal { .. } => 500,
            Self::Unauthorized => 401,
            Self::Forbidden { .. }
            | Self::ApprovalDenied
            | Self::ApprovalTimeout
            | Self::ApprovalUnavailable => 403,
            Self::Conflict { .. } | Self::ProjectLocked { .. } => 409,
            Self::ValidationFailed { .. } | Self::LoadFailed { .. } => 422,
            Self::Busy { .. } => 503,
            Self::ShowLocked => 423,
            Self::ApprovalRequired { .. } => 202,
            Self::RateLimited { .. } => 429,
        }
    }
}

impl LuxError {
    /// `Busy` without a message (plain back-pressure: a full queue or ring).
    #[must_use]
    pub const fn busy(retry_after_ms: u32) -> Self {
        Self::Busy {
            retry_after_ms,
            message: None,
        }
    }

    /// `Busy` that says what is busy (A2 deviation 11: a refused tap names the resource).
    #[must_use]
    pub fn busy_because(retry_after_ms: u32, message: impl Into<String>) -> Self {
        Self::Busy {
            retry_after_ms,
            message: Some(message.into()),
        }
    }

    /// An internal error with a fresh incident id; the full context is logged with the id
    /// (01 §21: clients only see the id).
    #[must_use]
    pub fn internal(context: impl std::fmt::Display) -> Self {
        let incident = new_incident_id();
        tracing::error!(%incident, "internal API error: {context}");
        Self::Internal {
            message: "internal error".to_owned(),
            incident,
        }
    }

    /// `InvalidParams` from a deserialization error.
    #[must_use]
    pub fn invalid_params(e: impl std::fmt::Display) -> Self {
        Self::InvalidParams {
            message: e.to_string(),
            path: None,
        }
    }

    /// The JSON-RPC error object (`{code, message, data}`).
    #[must_use]
    pub fn to_rpc(&self) -> RpcErrorObject {
        RpcErrorObject {
            code: self.rpc_code(),
            message: self.to_string(),
            data: serde_json::to_value(self).ok().map(LuxErrorData),
        }
    }
}

/// A fresh ULID for incidents (time-ordered, random low bits).
fn new_incident_id() -> Ulid {
    let mut ids = lux_core::IdGen::new();
    ids.next()
}

impl From<CmdError> for LuxError {
    fn from(e: CmdError) -> Self {
        match e {
            CmdError::ValidationFailed { index, reason } => {
                Self::ValidationFailed { index, reason }
            }
            CmdError::Forbidden(permission) => Self::Forbidden { permission },
            CmdError::RevConflict { base, current } => Self::Conflict {
                detail: ConflictDetail::Rev {
                    base: base.0,
                    current: current.0,
                },
            },
            CmdError::UndoConflict { blocking } => Self::Conflict {
                detail: ConflictDetail::Undo {
                    blocking: blocking.iter().map(|b| b.0).collect(),
                },
            },
            CmdError::UnknownGroup => Self::NotFound {
                what: "group".to_owned(),
                id: String::new(),
            },
            CmdError::NotLive(p) => Self::NotFound {
                what: "live parameter".to_owned(),
                id: p.to_string(),
            },
            other => Self::InvalidRequest {
                message: other.to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_shape_and_codes() {
        let e = LuxError::busy(50);
        assert_eq!(e.rpc_code(), -32011);
        assert_eq!(e.http_status(), 503);
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            serde_json::json!({"code": "Busy", "retry_after_ms": 50})
        );
        let e = LuxError::busy_because(1000, "every preview slot is in use");
        assert_eq!(
            e.to_string(),
            "busy, retry after 1000 ms: every preview slot is in use"
        );
        assert_eq!(
            serde_json::to_value(&e).unwrap(),
            serde_json::json!({"code": "Busy", "retry_after_ms": 1000,
                               "message": "every preview slot is in use"})
        );
    }
}
