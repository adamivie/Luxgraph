//! Portability guard for the GPU colour kernels (04 §5.10).
//!
//! FXC, the HLSL compiler D3D12 falls back to without `dxcompiler.dll`, cannot address a
//! function-local array or vector with a dynamic index: a write warns X3550 and forces the
//! enclosing loop to unroll, which fails with X3511 for loops it cannot bound (the limiter
//! did, on Windows CI), and the engine then falls back to the CPU colour pass. A dynamic index
//! is only allowed into memory that is addressable on every backend (storage, uniform and
//! workgroup buffers); everything else uses constant components. The module must also
//! translate with naga's HLSL (shader model 5.1, FXC's target), MSL and SPIR-V writers.

use lux_color::gpu::COLOR_WGSL;
use naga::{AddressSpace, Expression, Handle, Module, ShaderStage, TypeInner};

const ENTRY_POINTS: [&str; 3] = ["pass_a", "limiter", "pass_b"];

fn parse() -> Result<(Module, naga::valid::ModuleInfo), String> {
    let module =
        naga::front::wgsl::parse_str(COLOR_WGSL).map_err(|e| e.emit_to_string(COLOR_WGSL))?;
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .map_err(|e| format!("{e:?}"))?;
    Ok((module, info))
}

/// Why a dynamic index into `base` is not natively addressable on every backend, if it is not.
fn non_addressable(
    module: &Module,
    f: &naga::Function,
    base: Handle<Expression>,
) -> Option<String> {
    match &f.expressions[base] {
        Expression::Access { base, .. } | Expression::AccessIndex { base, .. } => {
            non_addressable(module, f, *base)
        }
        Expression::GlobalVariable(g) => {
            let var = &module.global_variables[*g];
            match var.space {
                AddressSpace::Storage { .. } | AddressSpace::Uniform | AddressSpace::WorkGroup => {
                    None
                }
                space => Some(format!(
                    "global `{}` in {space:?} space",
                    var.name.as_deref().unwrap_or("?")
                )),
            }
        }
        Expression::LocalVariable(l) => Some(format!(
            "function-local variable `{}`",
            f.local_variables[*l].name.as_deref().unwrap_or("?")
        )),
        Expression::FunctionArgument(i) => {
            let arg = f.arguments.get(*i as usize)?;
            let kind = match module.types[arg.ty].inner {
                TypeInner::Pointer { .. } => "pointer argument",
                _ => "value argument",
            };
            Some(format!("{kind} `{}`", arg.name.as_deref().unwrap_or("?")))
        }
        other => Some(format!("a value ({other:?})")),
    }
}

#[test]
fn no_dynamic_index_into_non_addressable_memory() {
    let (module, _) = parse().expect("valid WGSL");
    let functions = module
        .functions
        .iter()
        .map(|(_, f)| f)
        .chain(module.entry_points.iter().map(|e| &e.function));
    let mut bad = Vec::new();
    for f in functions {
        for (_, e) in f.expressions.iter() {
            if let Expression::Access { base, .. } = e
                && let Some(why) = non_addressable(&module, f, *base)
            {
                bad.push(format!(
                    "fn `{}`: dynamic index into {why}",
                    f.name.as_deref().unwrap_or("?")
                ));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "dynamic indices FXC cannot address (use constant components, or workgroup or \
         storage memory):\n{}",
        bad.join("\n")
    );
}

#[test]
fn translates_to_hlsl_shader_model_5_1() {
    let (module, info) = parse().expect("valid WGSL");
    let options = naga::back::hlsl::Options {
        shader_model: naga::back::hlsl::ShaderModel::V5_1,
        ..Default::default()
    };
    for ep in ENTRY_POINTS {
        let pipeline = naga::back::hlsl::PipelineOptions {
            entry_point: Some((ShaderStage::Compute, ep.to_owned())),
            multisampled: false,
        };
        let mut hlsl = String::new();
        naga::back::hlsl::Writer::new(&mut hlsl, &options, &pipeline)
            .write(&module, &info, None)
            .unwrap_or_else(|e| panic!("{ep}: {e:?}"));
        assert!(hlsl.contains(ep), "{ep}");
    }
}

#[test]
fn translates_to_msl() {
    let (module, info) = parse().expect("valid WGSL");
    for ep in ENTRY_POINTS {
        let pipeline = naga::back::msl::PipelineOptions {
            entry_point: Some((ShaderStage::Compute, ep.to_owned())),
            ..Default::default()
        };
        let (msl, _) = naga::back::msl::write_string(
            &module,
            &info,
            &naga::back::msl::Options::default(),
            &pipeline,
        )
        .unwrap_or_else(|e| panic!("{ep}: {e:?}"));
        assert!(msl.contains(ep), "{ep}");
    }
}

#[test]
fn translates_to_spirv() {
    let (module, info) = parse().expect("valid WGSL");
    for ep in ENTRY_POINTS {
        let pipeline = naga::back::spv::PipelineOptions {
            shader_stage: ShaderStage::Compute,
            entry_point: ep.to_owned(),
        };
        let words = naga::back::spv::write_vec(
            &module,
            &info,
            &naga::back::spv::Options::default(),
            Some(&pipeline),
        )
        .unwrap_or_else(|e| panic!("{ep}: {e:?}"));
        assert!(!words.is_empty(), "{ep}");
    }
}
