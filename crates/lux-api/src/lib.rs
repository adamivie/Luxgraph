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
//! | [`server`] | [`server::ApiServer`]: the tokio/axum server (`/ws`, REST, metrics), its configuration and origin/host checks |
//! | [`session`] | one WebSocket connection: hello/auth, JSON-RPC dispatch, streams, uploads |
//! | [`hub`] | client registry and fan-out: patch coalescing, resume ring, topics, live state |
//! | [`outbox`] | per-client prioritized send queue with backpressure (lag reset, latest-wins, stream frames) |
//! | [`dispatch`] | method table, permissions, parameter parsing, C5 calls with timeouts |
//! | [`rpc`] | JSON-RPC 2.0 envelopes and batches |
//! | [`rest`] | REST routes (01 §11) and idempotency |
//! | [`metrics`] | Prometheus counters |
//! | [`schema`] | TypeScript (specta) and JSON Schema generation |
//! | [`curve`] | normalized-control curve formulas and golden vectors |
//! | [`lxpg`] | LXPG pixel-geometry blob codec |
//! | [`discovery`] | runtime discovery file and sidecar announcement |
//! | [`pairing`] | pairing codes and local browser sessions (01 §15.3) |
//! | [`patch`] | patch-mode wire types: test patterns / identify (07 R10), address queries (09 R18), guardrails and fixes (09 C.5), the colour-order wizard (M1c B7) |
//! | [`stage`] | stage-mode wire types: emitters, selection resolve, canvases, buffer maps (LXBM), `csv_points` export (M1c B1–B5) |
//! | [`studio`] | the Studio web build served at `/` (07 §2.3) |
//! | [`wire`] | wire mirrors of command / document types for schema generation |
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
pub mod pairing;
pub mod patch;
pub mod proto;
pub mod rest;
pub mod rpc;
pub mod schema;
pub mod server;
pub mod session;
pub mod stage;
pub mod stream;
pub mod studio;
pub mod wire;

pub use auth::{Permission, Role, RoleGrant};
pub use control::{
    C5_CAPACITY, ControlRequest, ControlResponse, ControlTx, EngineHandle, Outbound,
    ReadbackSnapshot, RequestBody, ShowInfo, StreamFrame,
};
pub use error::LuxError;
pub use proto::{EngineStatus, SafeModeReason};
pub use stream::{FrameFlags, Lxb1Header, StreamKind};
