//! # lux-stage
//!
//! Stage mapping (03), M0 scope: Line/Matrix geometry, the CPU [`PixelTable`], selections
//! resolved to [`PixelSet`]s, the [`PatchTable`] consumed by `lux-output`, the
//! [`CompiledStage`] published in `CompiledShow.stage`, and the `layout_json` exporter used by
//! `tools/lux-recv`.
//!
//! Document types live in `lux-model` (see its crate docs) and are re-exported here as
//! [`doc`] and [`output_doc`] (errata E3: `lux-stage::output_doc` depends only on `lux-core`
//! and `lux-ic`; `lux-stage` never depends on `lux-color`/`lux-output`).
//!
//! **Owner:** stage agent. Skeleton by Foundation.

pub mod compile;
pub mod export;
pub mod geometry;
mod hash;
pub mod patch;
pub mod pixel_table;
pub mod selection;
#[cfg(test)]
mod test_util;

/// 03 stage document types (defined in `lux_model::doc::stage`).
pub mod doc {
    pub use lux_model::doc::stage::*;
}

/// 04 data-only output document types (defined in `lux_model::doc::output`; errata E3).
pub mod output_doc {
    pub use lux_model::doc::output::*;
}

pub use compile::{CompiledStage, StageCompiler, StageRt};
pub use export::{LayoutJson, export_layout};
pub use geometry::{ModelError, PropGeometry, prop_geometry};
pub use patch::{PatchController, PatchPort, PatchSegment, PatchTable, compile_patch};
pub use pixel_table::{
    EmitterRange, PixelTable, StrandRange, WireLayout, WireRun, compile_pixel_table,
    effective_emitter_order,
};
pub use selection::{PixelSet, Range32, parse_selection, render_selection, resolve};
