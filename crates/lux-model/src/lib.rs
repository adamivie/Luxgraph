//! # lux-model
//!
//! The LuxGraph document model (01 §5.1) and everything that is *data* rather than runtime:
//!
//! | Module | Content | Owner |
//! |---|---|---|
//! | [`document`] | [`Document`] (imbl, structurally shared), [`ProjectMeta`], [`ProjectSettings`] | model agent |
//! | [`schema`] | [`SchemaTag`] (`"luxgraph/graph@1.0.0"`) with major-version check | model agent |
//! | [`path`] | [`ParamPath`] (`/tracks/{id}/mixer/opacity`) and path helpers | model agent |
//! | [`param`] | [`ParamTable`], [`ParamPathHash`], [`ParamMetaRt`], [`ParamTableBuilder`]: path ↔ 01 `SlotId` | model agent |
//! | [`load`] | read-only M0 directory loader → [`LoadedProject`] | model agent |
//! | [`files`] | on-disk envelopes of the `stage/` files ([`files::PropsFile`], …) | model agent |
//! | [`json_schema`] | JSON Schemas of the M0 file kinds (`schemars`) | model agent |
//! | [`doc::stage`] | 03 stage document types (props, models, controllers, ports, selections) | stage agent |
//! | [`doc::output`] | 04 data-only output document types (errata E3 `output_doc`) | output agent |
//! | [`doc::graph`] | 02 graph JSON model (`luxgraph/graph@1.0.0`), [`doc::graph::PortType`], [`doc::graph::BlendMode`] | graph agent |
//! | [`doc::mixer`] | 05 mixer document (`performance/mixer.json`) | mixer agent |
//! | [`doc::asset`] | 06 asset references ([`doc::asset::AssetRef`], `assets/index.json`) | persistence agent (M1) |
//! | [`dirty`] | 01 §7.2 [`DirtySet`] with 03/06 details, produced by command handlers | compiler agent (M1) |
//!
//! ## Why the subsystem doc types live here
//! The spine puts `Document` in `lux-model` and orders crates `core ← model ← stage ← graph …`.
//! A `Document` that contains `Stage`, `Graph` and `Track` therefore cannot import them from
//! `lux-stage`/`lux-graph`/`lux-mixer` without a cycle. All *data-only* document types are
//! defined in [`doc`] and re-exported by their subsystem crate (`lux_stage::doc`,
//! `lux_stage::output_doc`, `lux_graph::model`, `lux_mixer::model`). Ownership of each
//! `doc/*.rs` file stays with the subsystem agent. This also satisfies errata E3: the output
//! doc types depend only on `lux-core` and `lux-ic`.

pub mod dirty;
pub mod doc;
pub mod document;
pub mod files;
pub mod json_schema;
pub mod load;
pub mod param;
pub mod path;
pub mod schema;

pub use dirty::{ArrDirtyDetail, DirtyClass, DirtySet, StageDirtyDetail};
pub use document::{Document, ProjectMeta, ProjectSettings};
pub use load::{LoadError, LoadedProject, load_project};
pub use param::{ParamMetaRt, ParamPathHash, ParamTable, ParamTableBuilder, ParamValueKind};
pub use path::ParamPath;
pub use schema::{SchemaError, SchemaTag};
