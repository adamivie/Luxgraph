//! # lux-ic
//!
//! LED driver IC database (04 §15): [`IcSpec`] records, the [`IcDb`] loaded from the embedded
//! `data/ics.json` (schema `luxgraph/ic-db@1.0.0`), the wire-level vocabulary shared by the
//! document model, the colour pipeline and the encoders ([`Emitter`], [`ColorOrder`],
//! [`BitDepth`], [`ChannelLayout`]) and the refresh-rate (`max_hz`) calculator.
//!
//! Depends only on `lux-core` (04 §2.1).
//!
//! **Owner:** output agent (`lux-ic` is part of the 04 subsystem).

pub mod db;
pub mod layout;
pub mod spec;

pub use db::{IcDb, IcDbError, IcDbFile, IcLayoutError};
pub use layout::{BitDepth, ChannelLayout, ColorOrder, Emitter};
pub use spec::{
    IcId, IcInterface, IcSpec, IcSpecError, OrderError, RefreshModel, WhiteSemantics, check_order,
};
