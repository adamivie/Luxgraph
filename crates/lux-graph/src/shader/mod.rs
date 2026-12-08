//! User WGSL shader nodes (02 §10, M1c-B1).

pub mod emit;
pub mod template;

pub use template::{
    CtxField, CtxMask, Flavour, ImageShaderNode, MemberType, ParamMember, ShaderBuilt,
    ShaderTemplate,
};
