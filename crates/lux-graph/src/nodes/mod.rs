//! Built-in M0 nodes (02 §21 M0 catalogue): `gen.solid`, `gen.gradient`, `gen.rainbow`,
//! `gen.chase`, `gen.sparkle`, `gen.noise`, `gen.test_pattern`, `topo.chase_strand`,
//! `fx.brightness`, `comp.blend`, `comp.selection_mask`, `sel.by_tag`, `ctl.lfo`, `ctl.time`,
//! `struct.graph_input`, `struct.graph_output`, `struct.constant_*`.
//!
//! Type refs use the `lux.` prefix and a major version: `lux.gen.solid@1`.

use crate::registry::NodeRegistry;

pub mod color;
pub(crate) mod common;
pub mod comp;
pub mod compose;
pub mod conv;
pub mod ctl;
pub mod fields;
pub mod fire;
pub mod fx;
pub mod generators;
pub mod math;
pub mod strands;
pub mod structure;
pub mod texture;
pub mod topo;
pub mod utility;

/// Registers every built-in node type.
pub fn register_builtin(registry: &mut NodeRegistry) {
    structure::register(registry);
    generators::register(registry);
    topo::register(registry);
    fx::register(registry);
    color::register(registry);
    comp::register(registry);
    compose::register(registry);
    ctl::register(registry);
    math::register(registry);
    conv::register(registry);
    fields::register(registry);
    strands::register(registry);
    utility::register(registry);
    texture::register(registry);
    fire::register(registry);
}
