//! User WGSL shader nodes (02 §10): re-export of [`crate::shader`] (path stability).

pub use crate::shader::{
    ReflectReport, ShaderError, ShaderNodeType, cached, prepare, reflect_source, shader_type_ref,
    shader_types_of,
};
