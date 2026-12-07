#![allow(clippy::unimplemented)] // M1a skeleton: owner bodies are `unimplemented!("owner: …")`.
//! # lux-api
//!
//! The engine's control API (01 §10, §11, §15, §21), M1a owner key **api**.
//!
//! | Module | Contents |
//! |---|---|
//! | [`error`] | [`LuxError`] with JSON-RPC / HTTP codes (01 §21) |
//! | [`proto`] | wire types: hello, status, notifications topics, safe-mode reason |
//! | [`auth`] | roles, permissions, tokens (01 §15) |
//! | [`control`] | the API ↔ Control boundary: [`ControlRequest`] over C5, [`Outbound`], [`EngineHandle`], [`ReadbackSnapshot`] (C8 view) |
//! | [`stream`] | LXB1 binary stream header codec (01 §10.8) and stream frames |
//! | [`server`] | server configuration; the tokio/axum server is built by the api owner |
//!
//! `lux-api` does **not** depend on `lux-engine`: the engine implements [`EngineHandle`] and
//! passes it to the server, so the dependency points engine → api.

pub mod auth;
pub mod control;
pub mod curve;
pub mod discovery;
pub mod dispatch;
pub mod error;
pub mod hub;
pub mod lxpg;
pub mod metrics;
pub mod outbox;
pub mod proto;
pub mod rest;
pub mod rpc;
pub mod schema;
pub mod session;
pub mod server;
pub mod stream;
pub mod wire;

pub use auth::{Permission, Role, RoleGrant};
pub use control::{
    C5_CAPACITY, ControlRequest, ControlResponse, ControlTx, EngineHandle, Outbound,
    ReadbackSnapshot, RequestBody, ShowInfo, StreamFrame,
};
pub use error::LuxError;
pub use proto::{EngineStatus, SafeModeReason};
pub use stream::{FrameFlags, Lxb1Header, StreamKind};
