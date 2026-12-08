//! The shader prelude (02 §10.2, M1c-B1 §1.3–1.4) and the generated text around user code.
//!
//! The module text naga parses is `prefix ++ user ++ suffix`:
//!
//! * **prefix** = [`PRELUDE`] (`LuxCtx`, `LuxFrame`, the `lux_*` helpers) plus a header: the
//!   frame-input constants (`const in0: u32 = 0u;`, one per `//! lux.input NAME : frame`), the
//!   private own-pixel state (`lux_own`, `lux_i`, `lux_n`, `lux_mode`) and `lux_load`. A
//!   non-opaque `lux_load` returns the own-pixel value passed into the call (every load was
//!   proven to read pixel `i`); the opaque one reads the frame's storage binding (bounds
//!   checked: out of range reads 0), or the passed value when the frame is not bound to a
//!   buffer (unconnected: every pixel has that value).
//! * **suffix** (template builds only) = the call wrapper `lux_call` and a probe entry point
//!   (removed after compaction). The wrapper fills the private params copy, initialises the
//!   loop budget, the own-pixel state and `lux_frame`, and calls the flavour function.
//!
//! Field / Pixel wrapper:
//! `fn lux_call(ctx: LuxCtx, i: u32, n: u32, p: array<f32, N>, own: array<vec4<f32>, K>,
//! mode: u32) -> vec4<f32>` (a Field `f32` result comes back as `vec4(v, 0, 0, 0)`).
//! Image wrapper: `fn lux_call(uv: vec2<f32>, px: vec2<f32>, p: array<f32, N>,
//! fr: LuxFrame) -> vec4<f32>`. `N = max(param slots, 1)`, `K = max(frames, 1)`.

use std::fmt::Write as _;

use smol_str::SmolStr;

use super::template::{Flavour, MemberType, ParamMember};

/// The prelude text.
pub const PRELUDE: &str = include_str!("prelude.wgsl");

/// Name of the private copy of the user's params struct the wrapper fills.
pub const PARAMS_STORE: &str = "lux_pstore";

/// Binding group the opaque frame buffers use inside a template (rebound at emission).
const TEMPLATE_FRAME_GROUP: u32 = 3;

/// The prefix: prelude plus the frame header. `opaque` selects the storage-reading
/// `lux_load`.
#[must_use]
pub fn prefix(frames: &[SmolStr], opaque: bool) -> String {
    let mut s = String::with_capacity(PRELUDE.len() + 1024);
    s.push_str(PRELUDE);
    if !s.ends_with('\n') {
        s.push('\n');
    }
    let k = frames.len().max(1);
    let _ = writeln!(
        s,
        "// ---- generated header ----\n\
         var<private> lux_own: array<vec4<f32>, {k}>;\n\
         var<private> lux_i: u32;\n\
         var<private> lux_n: u32;\n\
         var<private> lux_mode: u32;"
    );
    for (j, name) in frames.iter().enumerate() {
        let _ = writeln!(s, "const {name}: u32 = {j}u;");
    }
    if !frames.is_empty() {
        let last = frames.len() - 1;
        if opaque {
            for j in 0..frames.len() {
                let _ = writeln!(
                    s,
                    "@group({TEMPLATE_FRAME_GROUP}) @binding({}) var<storage, read> \
                     lux_fin{j}_rgbw: array<vec2<u32>>;",
                    2 * j
                );
            }
            let _ = writeln!(
                s,
                "fn lux_load(f: u32, j: u32) -> vec4<f32> {{\n    \
                 let k = min(f, {last}u);\n    \
                 if (((lux_mode >> k) & 1u) == 0u) {{ return lux_own[k]; }}\n    \
                 if (j >= lux_n) {{ return vec4<f32>(0.0); }}\n    \
                 switch k {{"
            );
            for j in 0..frames.len() {
                let _ = writeln!(
                    s,
                    "        case {j}u: {{ let v = lux_fin{j}_rgbw[j]; \
                     return vec4<f32>(unpack2x16float(v.x), unpack2x16float(v.y)); }}"
                );
            }
            s.push_str("        default: { return vec4<f32>(0.0); }\n    }\n}\n");
        } else {
            let _ = writeln!(
                s,
                "fn lux_load(f: u32, j: u32) -> vec4<f32> {{ return lux_own[min(f, {last}u)]; }}"
            );
        }
    }
    s.push_str("// ---- user source ----\n");
    s
}

/// What the wrapper needs to know.
#[derive(Clone, Debug)]
pub struct WrapperSpec<'a> {
    /// Flavour (Field, Pixel or Image).
    pub flavour: Flavour,
    /// The Field function returns `f32`.
    pub scalar_out: bool,
    /// Params members (empty: no params struct).
    pub params: &'a [ParamMember],
    /// Param block slots.
    pub param_len: u32,
    /// Name of the user's params struct type (when `params` is non-empty).
    pub params_type: Option<&'a str>,
    /// Frame inputs.
    pub frames: usize,
    /// Initial loop budget.
    pub loop_budget: u32,
}

fn member_value(m: &ParamMember) -> String {
    let o = m.offset;
    match m.ty {
        MemberType::F32 => format!("p[{o}u]"),
        MemberType::I32 => format!("i32(floor(p[{o}u] + 0.5))"),
        MemberType::U32 => format!("u32(max(floor(p[{o}u] + 0.5), 0.0))"),
        MemberType::Bool => format!("p[{o}u] > 0.5"),
        MemberType::VecF(n) => {
            let c: Vec<String> = (0..u32::from(n))
                .map(|k| format!("p[{}u]", o + k))
                .collect();
            format!("vec{n}<f32>({})", c.join(", "))
        }
    }
}

/// The suffix: params store, wrapper and probe.
#[must_use]
pub fn suffix(w: &WrapperSpec<'_>) -> String {
    let n = w.param_len.max(1);
    let k = w.frames.max(1);
    let mut s = String::from("\n// ---- generated wrapper ----\n");
    if let Some(ty) = w.params_type {
        let _ = writeln!(s, "var<private> {PARAMS_STORE}: {ty};");
    }
    let mut fill = String::new();
    if w.params_type.is_some() {
        for m in w.params {
            let _ = writeln!(fill, "    {PARAMS_STORE}.{} = {};", m.name, member_value(m));
        }
    }
    let _ = writeln!(fill, "    lux_budget = {}u;", w.loop_budget);
    match w.flavour {
        Flavour::Image => {
            let _ = write!(
                s,
                "fn lux_call(uv: vec2<f32>, px: vec2<f32>, p: array<f32, {n}>, fr: LuxFrame) \
                 -> vec4<f32> {{\n{fill}    lux_frame = fr;\n    return image(uv, px);\n}}\n\
                 @fragment fn lux_probe() -> @location(0) vec4<f32> {{\n    \
                 return lux_call(vec2<f32>(), vec2<f32>(), array<f32, {n}>(), LuxFrame());\n}}\n"
            );
        }
        _ => {
            let call = match (w.flavour, w.scalar_out) {
                (Flavour::Pixel, _) => "pixel(ctx, i)".to_owned(),
                (_, true) => "vec4<f32>(field(ctx), 0.0, 0.0, 0.0)".to_owned(),
                _ => "field(ctx)".to_owned(),
            };
            let _ = write!(
                s,
                "fn lux_call(ctx: LuxCtx, i: u32, n: u32, p: array<f32, {n}>, \
                 own: array<vec4<f32>, {k}>, mode: u32) -> vec4<f32> {{\n{fill}    \
                 lux_own = own;\n    lux_i = i;\n    lux_n = n;\n    lux_mode = mode;\n    \
                 lux_frame = LuxFrame(ctx.time, ctx.beat, ctx.dt, vec2<f32>(0.0));\n    \
                 return {call};\n}}\n\
                 @compute @workgroup_size(1) fn lux_probe() {{\n    \
                 _ = lux_call(LuxCtx(), 0u, 1u, array<f32, {n}>(), array<vec4<f32>, {k}>(), 0u);\n}}\n"
            );
        }
    }
    s
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn validate(text: &str) {
        let m = naga::front::wgsl::parse_str(text)
            .map_err(|e| e.emit_to_string(text))
            .unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::default(),
        )
        .validate(&m)
        .map_err(|e| e.emit_to_string(text))
        .unwrap();
    }

    #[test]
    fn prelude_and_headers_validate() {
        validate(&prefix(&[], false));
        let f = [SmolStr::new("in0"), SmolStr::new("in1")];
        validate(&prefix(&f, false));
        validate(&prefix(&f, true));
    }

    #[test]
    fn wrappers_validate() {
        let members = [
            ParamMember {
                name: "a".into(),
                ty: MemberType::F32,
                offset: 0,
            },
            ParamMember {
                name: "b".into(),
                ty: MemberType::I32,
                offset: 1,
            },
            ParamMember {
                name: "c".into(),
                ty: MemberType::U32,
                offset: 2,
            },
            ParamMember {
                name: "d".into(),
                ty: MemberType::VecF(3),
                offset: 3,
            },
        ];
        let user = "struct P { a: f32, b: i32, c: u32, d: vec3<f32> }\n\
                    @group(0) @binding(0) var<uniform> params: P;\n\
                    fn field(ctx: LuxCtx) -> f32 { return ctx.time; }\n\
                    fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> { return lux_load(in0, i); }\n\
                    fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> { return vec4<f32>(uv, px); }\n";
        let f = [SmolStr::new("in0")];
        for (flavour, scalar) in [
            (Flavour::Field, true),
            (Flavour::Pixel, false),
            (Flavour::Image, false),
        ] {
            let w = WrapperSpec {
                flavour,
                scalar_out: scalar,
                params: &members,
                param_len: 6,
                params_type: Some("P"),
                frames: 1,
                loop_budget: 9,
            };
            validate(&format!("{}{user}{}", prefix(&f, true), suffix(&w)));
        }
    }
}
