//! GPU passes of Image-flavour shader nodes (02 §10.1, M1c-B1 §4.5): one
//! `lux_render::gpu::raster::ImagePass` per `Step::ShaderImage`, built against the
//! instance's executor buffers (params as `lux_pv`, derived values as `lux_dv` — the node's
//! clock written by its `prepare`). Compiler thread only.

use lux_graph::GraphProgram;
use lux_graph::plan::RenderPlan;
use lux_graph::program::Step;
use lux_graph::shader::lower::{IMAGE_ENTRY, image_module};
use lux_render::gpu::GpuContext;
use lux_render::gpu::executor::GpuPassBuilder;
use lux_render::gpu::raster::{ImagePass, ImagePassDesc};

/// Appends one `ImagePass` builder per Image shader step of `program` to `out` (keyed by
/// node slot). Against `ctx`'s device limits, an output larger than `max_texture_dimension_2d` is
/// `E0707` and a param block larger than the uniform binding limit is `E0701`; the pipeline is
/// created (and executed once with scratch bindings, `lux_render::gpu::warm`) here, in an error
/// scope ([`ImagePass::prepare`]), so a module the driver rejects is
/// `E0701` too. All are reported as the build error string, which makes the instance keep the
/// node's last good version or fall back (02 §10.4).
///
/// # Errors
/// A message naming the node and the reason.
pub fn build_shader_passes(
    program: &GraphProgram,
    plan: &RenderPlan,
    ctx: &GpuContext,
    out: &mut Vec<(u32, Box<dyn GpuPassBuilder>)>,
) -> Result<(), String> {
    let limits = ctx.device.limits();
    let params_vec4 = program.params.block_len.div_ceil(4);
    let derived_vec4 = program.derived_len.div_ceil(4).max(1);
    let max_uniform = limits.max_uniform_buffer_binding_size;
    for st in &program.steps {
        let Step::ShaderImage {
            node,
            shader,
            inputs,
            texture,
            params,
        } = st
        else {
            continue;
        };
        let img = program
            .shaders
            .get(usize::from(*shader))
            .ok_or_else(|| format!("Image shader node #{node}: shader {shader} missing"))?;
        let max_dim = limits.max_texture_dimension_2d;
        if img.width > max_dim || img.height > max_dim {
            return Err(format!(
                "E0707: Image shader node #{node}: output {}×{} exceeds the adapter's \
                 max_texture_dimension_2d {max_dim}",
                img.width, img.height
            ));
        }
        let uses_params = img.template.param_len > 0;
        if uses_params && u64::from(params_vec4) * 16 > max_uniform {
            return Err(format!(
                "E0701: Image shader node #{node}: the param block ({params_vec4} vec4) exceeds \
                 max_uniform_buffer_binding_size {max_uniform}"
            ));
        }
        if u64::from(derived_vec4) * 16 > max_uniform {
            return Err(format!(
                "E0701: Image shader node #{node}: the derived block ({derived_vec4} vec4) \
                 exceeds max_uniform_buffer_binding_size {max_uniform}"
            ));
        }
        let wgsl = image_module(
            &img.template,
            params.0,
            if uses_params { params_vec4 } else { 0 },
            img.derived,
            derived_vec4,
        )
        .map_err(|e| format!("Image shader node #{node}: {e}"))?;
        let tres = |t: u16| plan.texture_res.get(usize::from(t)).copied();
        let output =
            tres(*texture).ok_or_else(|| format!("Image shader node #{node}: bad output"))?;
        let pass = ImagePass::prepare(
            ctx,
            ImagePassDesc {
                label: format!("lux.shader.image.{}", img.template.h8()),
                wgsl,
                entry: IMAGE_ENTRY.to_owned(),
                inputs: inputs.iter().map(|i| i.and_then(tres)).collect(),
                output,
                params_vec4: if uses_params { params_vec4 } else { 0 },
                derived_vec4,
            },
        )
        .map_err(|e| format!("E0701: Image shader node #{node}: {e}"))?;
        out.push((u32::from(*node), pass));
    }
    Ok(())
}
