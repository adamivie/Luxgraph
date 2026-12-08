#![allow(clippy::unwrap_used, clippy::panic)]

use super::reflect::reflect;
use super::*;

const FIELD: &str = "//! lux.node name=\"Glow\" doc=\"A glow.\"
//! lux.param gain : f32 = 0.5 range(0, 2) curve(log)
//! lux.param tint : color = (1, 0.5, 0, 1)
//! lux.param mode : enum(add, mul) = mul
//! lux.param steps : i32 = 4
struct Params { gain: f32, tint: vec4<f32>, mode: u32, steps: i32 }
@group(0) @binding(0) var<uniform> params: Params;
fn helper(x: f32) -> f32 { return x * params.gain; }
fn field(ctx: LuxCtx) -> vec4<f32> {
    var acc = 0.0;
    for (var i = 0; i < params.steps; i++) { acc += helper(ctx.pos.x); }
    return vec4<f32>(acc * params.tint.xyz, ctx.time);
}
";

fn codes(d: &[Diagnostic]) -> Vec<String> {
    d.iter().map(|x| x.code.to_string()).collect()
}

#[test]
fn reflects_field_params_and_mask() {
    let r = reflect(FIELD).unwrap();
    assert_eq!(r.flavour, Flavour::Field);
    assert!(!r.scalar_out);
    assert_eq!(r.params_type.as_deref(), Some("Params"));
    let names: Vec<_> = r.members.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["gain", "tint", "mode", "steps"]);
    assert_eq!(r.members[1].offset, 1);
    assert_eq!(r.members[2].offset, 5);
    assert_eq!(r.param_len, 7);
    assert_eq!(
        r.members[2].ptype,
        PType::Enum(vec!["add".into(), "mul".into()])
    );
    let mut want = CtxMask::default();
    want.insert(CtxField::Pos);
    want.insert(CtxField::Time);
    assert_eq!(r.ctx_mask, want);
    assert!(!r.pixel_bound());
}

#[test]
fn descriptor_from_reflection() {
    let t = prepare(FIELD).unwrap();
    let d = t.descriptor();
    assert_eq!(d.label, "Glow");
    assert_eq!(d.doc, "A glow.");
    assert_eq!(
        d.outputs[0].ty,
        PortTypeSpec::Exact(PortType::Field(Elem::Color))
    );
    let keys: Vec<_> = d.params.iter().map(|p| p.key).collect();
    assert_eq!(keys, ["source", "file", "gain", "tint", "mode", "steps"]);
    let gain = &d.params[2];
    assert_eq!(gain.ui.curve, ParamCurve::Log);
    assert!(
        matches!(gain.kind, ParamKind::Float { min, max, default, .. } if min == 0.0 && max == 2.0 && default == 0.5)
    );
    assert!(matches!(
        d.params[4].kind,
        ParamKind::Enum { default: 1, .. }
    ));
    assert_eq!(t.backends(), BackendSet::GPU);
    assert_eq!(d.ty, shader_type_ref(FIELD));
}

#[test]
fn ctx_mask_whole_use_sets_every_bit() {
    let src = "fn h(c: LuxCtx) -> f32 { return c.dt; }\n\
               fn field(ctx: LuxCtx) -> f32 { return h(ctx); }\n";
    assert_eq!(reflect(src).unwrap().ctx_mask, CtxMask::ALL);
    let src = "fn field(ctx: LuxCtx) -> f32 { return f32(ctx.strand_index) + ctx.normal.x; }\n";
    let r = reflect(src).unwrap();
    assert!(r.pixel_bound());
    assert!(r.scalar_out);
    assert_eq!(codes(&r.notes), ["I0705"]);
}

#[test]
fn flavour_detection_and_signatures() {
    let both = "fn field(c: LuxCtx) -> f32 { return 0.0; }\n\
                fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> { return vec4<f32>(); }\n";
    let e = reflect(both).unwrap_err();
    assert!(e[0].message.contains("ambiguous flavour"), "{e:?}");
    assert_eq!(e[0].span.as_deref().copied().unwrap().line, 1);
    let e = reflect("fn f() {}\n").unwrap_err();
    assert!(e[0].message.contains("no shader flavour"));
    let e = reflect("\nfn pixel(c: LuxCtx) -> vec4<f32> { return vec4<f32>(); }\n").unwrap_err();
    assert!(e[0].message.contains("wrong signature"), "{e:?}");
    assert_eq!(e[0].span.as_deref().copied().unwrap().line, 2);
    let e = reflect("fn image(uv: vec2<f32>) -> vec4<f32> { return vec4<f32>(); }\n").unwrap_err();
    assert!(
        e[0].message
            .contains("fn image(uv: vec2<f32>, px: vec2<f32>)")
    );
    let r = reflect("@compute @workgroup_size(1) fn main() {}\n").unwrap();
    assert_eq!(r.flavour, Flavour::Compute);
    let t = prepare("@compute @workgroup_size(2) fn main() {}\n").unwrap();
    assert!(t.template.is_none());
}

#[test]
fn type_matching_table() {
    let ok = [
        ("f32", "f32"),
        ("i32", "i32"),
        ("u32", "u32"),
        ("u32", "enum(a, b)"),
        ("u32", "bool"),
        ("vec4<f32>", "color"),
        ("vec2<f32>", "vec2"),
        ("vec3<f32>", "vec3"),
        ("vec4<f32>", "vec4"),
    ];
    let bad = [
        ("f32", "i32"),
        ("i32", "u32"),
        ("u32", "f32"),
        ("vec3<f32>", "color"),
        ("vec2<f32>", "vec3"),
        ("f32", "color"),
    ];
    for (wgsl, decl) in ok {
        let src = format!(
            "//! lux.param x : {decl}\nstruct P {{ x: {wgsl} }}\n@group(0) @binding(0) var<uniform> p: P;\n\
             fn field(c: LuxCtx) -> f32 {{ _ = p.x; return 0.0; }}\n"
        );
        assert!(
            reflect(&src).is_ok(),
            "{wgsl} {decl}: {:?}",
            reflect(&src).err()
        );
    }
    for (wgsl, decl) in bad {
        let src = format!(
            "//! lux.param x : {decl}\nstruct P {{ x: {wgsl} }}\n@group(0) @binding(0) var<uniform> p: P;\n\
             fn field(c: LuxCtx) -> f32 {{ _ = p.x; return 0.0; }}\n"
        );
        let e = reflect(&src).unwrap_err();
        assert_eq!(e[0].code, "E0701");
        assert_eq!(
            e[0].span.as_deref().copied().unwrap().line,
            1,
            "{wgsl} {decl}"
        );
    }
    // A directive naming no member.
    let e =
        reflect("//! lux.param y : f32\nfn field(c: LuxCtx) -> f32 { return 0.0; }\n").unwrap_err();
    assert!(e[0].message.contains("names no member"));
    // A bad default.
    let e = reflect(
        "//! lux.param x : enum(a, b) = c\nstruct P { x: u32 }\n@group(0) @binding(0) var<uniform> p: P;\n\
         fn field(c: LuxCtx) -> f32 { _ = p.x; return 0.0; }\n",
    )
    .unwrap_err();
    assert!(e[0].message.contains("default"));
}

#[test]
fn unsupported_resources_and_samplers() {
    let e = reflect(
        "@group(0) @binding(0) var<storage, read> b: array<f32>;\n\
         fn field(c: LuxCtx) -> f32 { return b[0]; }\n",
    )
    .unwrap_err();
    assert!(e[0].message.contains("unsupported resource"), "{e:?}");
    assert_eq!(e[0].span.as_deref().copied().unwrap().line, 1);
    let e = reflect(
        "@group(0) @binding(0) var t: texture_2d<f32>;\n\
         @group(0) @binding(1) var s0: sampler;\n@group(0) @binding(2) var s1: sampler;\n\
         fn field(c: LuxCtx) -> f32 { return lux_sample(t, c.uv).x; }\n",
    )
    .unwrap_err();
    assert!(e[0].message.contains("samplers"));
    let r = reflect(
        "//! lux.input t : texture\n@group(0) @binding(0) var t: texture_2d<f32>;\n\
         fn field(c: LuxCtx) -> vec4<f32> { return lux_sample(t, c.uv); }\n",
    )
    .unwrap();
    assert_eq!(r.textures, ["t"]);
}

#[test]
fn frames_own_and_neighbour_loads() {
    let own = "//! lux.input src : frame\n\
               fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> { let k = i; return lux_load(src, k) * 0.5; }\n";
    let r = reflect(own).unwrap();
    assert!(!r.opaque);
    assert_eq!(r.frames, ["src"]);
    let nb = "//! lux.input src : frame\n\
              fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> { return lux_load(src, i + 1u); }\n";
    assert!(reflect(nb).unwrap().opaque);
    let helper = "//! lux.input src : frame\n\
                  fn h(j: u32) -> vec4<f32> { return lux_load(src, j); }\n\
                  fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> { return h(i); }\n";
    assert!(reflect(helper).unwrap().opaque);
    let unused = "//! lux.input a : frame\n//! lux.input b : frame\n\
                  fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> { return lux_load(a, i); }\n";
    let r = reflect(unused).unwrap();
    assert_eq!(codes(&r.notes), ["W0703"]);
    assert_eq!(r.notes[0].span.as_deref().copied().unwrap().line, 2);
    let e = reflect("//! lux.input a : frame\nfn field(c: LuxCtx) -> f32 { return 0.0; }\n")
        .unwrap_err();
    assert!(e[0].message.contains("Pixel flavour only"));
}

#[test]
fn errors_map_to_user_lines() {
    let e = reflect("// one\n// two\nfn field(c: LuxCtx) -> f32 { return 1.0 }\n").unwrap_err();
    assert_eq!(e[0].code, "E0701");
    assert_eq!(e[0].span.as_deref().copied().unwrap().line, 3, "{e:?}");
    // Validation error (type mismatch) on line 2.
    let e = reflect("fn field(c: LuxCtx) -> f32 {\n  return c.pos;\n}\n").unwrap_err();
    assert_eq!(e[0].span.as_deref().copied().unwrap().line, 2, "{e:?}");
    // After multi-byte characters: column in UTF-16 units.
    let e = reflect("// é𝄞\nfn field(c: LuxCtx) -> f32 { let é = 1.0; return x; }\n").unwrap_err();
    let s = e[0].span.as_deref().copied().unwrap();
    assert_eq!(s.line, 2);
    let line = "fn field(c: LuxCtx) -> f32 { let é = 1.0; return x; }";
    let col = line[..line.find("x;").unwrap()].encode_utf16().count() as u32 + 1;
    assert_eq!(s.col, col);
    // Legacy grammar.
    let e = reflect("//! @kind field\nfn field(c: LuxCtx) -> f32 { return 1.0; }\n").unwrap_err();
    assert!(e[0].message.starts_with("legacy directive '@kind'"));
}

#[test]
fn template_rewrite_structure() {
    let t = prepare(FIELD).unwrap();
    let tpl = t.template.as_ref().unwrap();
    let m = &tpl.module;
    // No uniform remains; the params store is private; the probe is gone.
    assert!(
        m.global_variables
            .iter()
            .all(|(_, g)| g.space != naga::AddressSpace::Uniform)
    );
    assert!(
        m.global_variables
            .iter()
            .any(|(_, g)| g.name.as_deref() == Some(prelude::PARAMS_STORE))
    );
    assert!(m.entry_points.is_empty());
    // Compaction dropped unused prelude helpers.
    let fns: Vec<_> = m
        .functions
        .iter()
        .filter_map(|(_, f)| f.name.clone())
        .collect();
    assert!(fns.contains(&"lux_call".to_owned()));
    assert!(fns.contains(&"helper".to_owned()));
    assert!(!fns.contains(&"lux_worley3".to_owned()), "{fns:?}");
    // Loop guard present (the user's for loop).
    let text = emit::emit_template(tpl, 3, emit::EmitBindings { group: 2, first: 4 }).unwrap();
    let p = emit::prefix(tpl, 3);
    assert!(text.contains(&format!("fn {p}lux_call(")), "{text}");
    assert!(text.contains(&format!("fn {p}helper(")));
    assert!(text.contains("4096u"), "{text}");
    assert!(text.contains(&format!("{p}lux_budget")));
    // Every module-scope name carries the prefix and no `__`.
    for (_, f) in m.functions.iter() {
        let n = format!("{p}{}", f.name.as_deref().unwrap());
        assert!(text.contains(&n));
        assert!(!n.contains("__"));
    }
    assert!(!text.contains("var<uniform>"));
    // Re-parses and validates.
    let back = naga::front::wgsl::parse_str(&text).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    )
    .validate(&back)
    .unwrap();
}

#[test]
fn directive_only_edit_keeps_emitted_text() {
    let edited = FIELD.replace("range(0, 2)", "range(0, 8) label(\"Amount\")");
    let a = prepare(FIELD).unwrap();
    let b = prepare(&edited).unwrap();
    assert_ne!(a.descriptor().ty, b.descriptor().ty);
    assert_eq!(a.semantic_hash, b.semantic_hash);
    let bind = emit::EmitBindings { group: 2, first: 0 };
    assert_eq!(
        emit::emit_template(a.template.as_ref().unwrap(), 0, bind).unwrap(),
        emit::emit_template(b.template.as_ref().unwrap(), 0, bind).unwrap()
    );
    let code = FIELD.replace("acc * params.tint", "acc * 2.0 * params.tint");
    let c = prepare(&code).unwrap();
    assert_ne!(a.semantic_hash, c.semantic_hash);
}

#[test]
fn texture_sample_outside_image_is_rejected_with_a_span() {
    let src = "@group(0) @binding(0) var t: texture_2d<f32>;\n@group(0) @binding(1) var s: sampler;\n\
               fn field(c: LuxCtx) -> vec4<f32> {\n  return textureSample(t, s, c.uv);\n}\n";
    let e = prepare(src).unwrap_err();
    assert_eq!(e.0[0].code, "E0701");
    // The image flavour accepts it.
    let img = "@group(0) @binding(0) var t: texture_2d<f32>;\n@group(0) @binding(1) var s: sampler;\n\
               fn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> { return textureSample(t, s, uv); }\n";
    let t = prepare(img).unwrap();
    let wgsl = lower::image_module(t.template.as_ref().unwrap(), 0, 0, 0, 1).unwrap();
    assert!(wgsl.contains("lux_image_main"));
    let m = naga::front::wgsl::parse_str(&wgsl).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::default(),
    )
    .validate(&m)
    .unwrap();
}

#[test]
fn opaque_pixel_template_binds_frames() {
    let src = "//! lux.input src : frame\n\
               fn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> {\n\
                 let l = lux_load(src, i - 1u);\n  let r = lux_load(src, i + 1u);\n\
                 return 0.5 * (l + r);\n}\n";
    let t = prepare(src).unwrap();
    let tpl = t.template.as_ref().unwrap();
    assert!(tpl.opaque);
    let text = emit::emit_template(tpl, 0, emit::EmitBindings { group: 2, first: 6 }).unwrap();
    assert!(text.contains("@group(2) @binding(6)"), "{text}");
}

#[test]
fn loop_limits_flow_into_the_template() {
    let src = "//! lux.node loop_limit=65536 loop_budget=16777216\n\
               fn field(c: LuxCtx) -> f32 { var a = 0.0; loop { a += 1.0; if (a > 1e9) { break; } } return a; }\n";
    let t = prepare(src).unwrap();
    let tpl = t.template.as_ref().unwrap();
    assert_eq!(tpl.loop_limit, 65536);
    let text = emit::emit_template(tpl, 0, emit::EmitBindings { group: 2, first: 0 }).unwrap();
    assert!(text.contains("65536u"));
    assert!(text.contains("16777216u"));
}

#[test]
fn reserved_member_names_and_check() {
    let e = prepare(
        "struct P { width: f32 }\n@group(0) @binding(0) var<uniform> p: P;\n\
         fn field(c: LuxCtx) -> f32 { return p.width; }\n",
    )
    .unwrap_err();
    assert!(e.to_string().contains("reserved"));
}

#[test]
fn suspect_flag_round_trip() {
    let h = [7u8; 32];
    let g0 = suspect_generation();
    set_suspect(h, true);
    assert!(is_suspect(&h));
    assert!(suspect_generation() > g0);
    set_suspect(h, false);
    assert!(!is_suspect(&h));
}

/// Naga round trip over the corpus (spec 02 §10.3 VERIFY): parse → rewrite → write → re-parse
/// and validate.
#[test]
fn corpus_round_trip() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/shader_corpus");
    let mut n = 0;
    for e in std::fs::read_dir(&dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().and_then(|x| x.to_str()) != Some("wgsl") {
            continue;
        }
        let src = std::fs::read_to_string(&p).unwrap();
        let t = prepare(&src).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        let Some(tpl) = &t.template else { continue };
        let text = emit::emit_template(tpl, 1, emit::EmitBindings { group: 2, first: 0 }).unwrap();
        let m = naga::front::wgsl::parse_str(&text)
            .unwrap_or_else(|e| panic!("{}: {}", p.display(), e.emit_to_string(&text)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::default(),
        )
        .validate(&m)
        .unwrap_or_else(|e| panic!("{}: {}", p.display(), e.emit_to_string(&text)));
        rewrite::probe_emit(tpl).unwrap();
        n += 1;
    }
    assert!(n >= 5, "corpus too small: {n}");
}

// ---- adversarial (M1c-B1 audit, 2026-12-08) ----

/// Malformed directives are `E0701` (or `W0703`) at the directive's line, never a panic.
#[test]
fn malformed_directives_are_errors_with_spans() {
    let body = "struct Params { x: f32 }\n@group(0) @binding(0) var<uniform> params: Params;\n\
                fn field(c: LuxCtx) -> f32 { return params.x; }\n";
    let cases = [
        "//! lux.param",
        "//! lux.param x",
        "//! lux.param x :",
        "//! lux.param x : f32 =",
        "//! lux.param x : f32 = (1,",
        "//! lux.param x : f32 = 1 range(1)",
        "//! lux.param x : f32 = 1 range(1,",
        "//! lux.param x : f32 = 1 range(2, 1)",
        "//! lux.param x : f32 = 1 label(\"unterminated",
        "//! lux.param x : f32 = 1 curve(cubic)",
        "//! lux.param x : f32 = 1 unit(furlong)",
        "//! lux.param x : f32 = 1e400",
        "//! lux.param x : f32 = #12345",
        "//! lux.param x : f32 = true",
        "//! lux.param x : i32 = 1",
        "//! lux.param x : f32 = 1 range(0, 1) range(0, 2) ) (",
        "//! lux.param 名 : f32",
        "//! lux.param x : f32 = 1 ; drop",
        "//! lux.node name=\"unterminated",
        "//! lux.node loop_limit=0",
        "//! lux.node loop_limit=-5",
        "//! lux.node loop_budget=1e30",
        "//! lux.node name",
        "//! lux.input t : texture canvas(",
        "//! lux.input t : sampler",
        "//! lux.input t : frame",
        "//! lux.output o : texture size(0, 5)",
        "//! lux.output o : texture size(4)",
        "//! lux.output o : buffer",
        "//! @param x: f32 = 1 [0, 1]",
    ];
    for (k, d) in cases.iter().enumerate() {
        let src = format!("// header\n{d}\n{body}");
        let e = prepare(&src).expect_err(d);
        let first =
            e.0.iter()
                .find(|x| x.is_error())
                .unwrap_or_else(|| panic!("{d}: {e:?}"));
        assert_eq!(first.code, "E0701", "case {k} {d}: {e:?}");
        // The directive itself, or the member it fails to declare, is at line 2.
        let span = first.span.as_deref().copied();
        assert!(span.is_some_and(|s| s.line == 2), "case {k} {d}: {first:?}");
    }
}

/// Enum options are matched case-insensitively by the param decoder, so two options that
/// differ only in case (or repeat) would make the later one unreachable: `E0701`.
#[test]
fn duplicate_enum_options_are_rejected() {
    for opts in ["a, a", "soft, Soft", "x, y, X"] {
        let src = format!(
            "//! lux.param m : enum({opts})\nstruct P {{ m: u32 }}\n\
             @group(0) @binding(0) var<uniform> p: P;\nfn field(c: LuxCtx) -> f32 {{ return f32(p.m); }}\n"
        );
        let e = prepare(&src).expect_err(opts);
        assert!(
            e.0.iter()
                .any(|d| d.code == "E0701" && d.message.contains("duplicate enum option")),
            "{opts}: {e:?}"
        );
        assert_eq!(e.0[0].span.as_deref().copied().unwrap().line, 1);
    }
}

/// Params type mismatches, missing members and unsupported member types point at a line.
#[test]
fn params_mismatches_point_at_lines() {
    // Directive without member.
    let e = prepare(
        "//! lux.param ghost : f32\nstruct P { x: f32 }\n@group(0) @binding(0) var<uniform> p: P;\n\
         fn field(c: LuxCtx) -> f32 { return p.x; }\n",
    )
    .unwrap_err();
    assert!(e.0[0].message.contains("names no member"), "{e:?}");
    assert_eq!(e.0[0].span.as_deref().copied().unwrap().line, 1);
    // Unsupported member type: located at the params struct.
    let e = prepare(
        "struct P {\n  x: f32,\n  m: mat2x2<f32>,\n}\n@group(0) @binding(0) var<uniform> p: P;\n\
         fn field(c: LuxCtx) -> f32 { return p.x; }\n",
    )
    .unwrap_err();
    assert!(e.0[0].message.contains("unsupported type"), "{e:?}");
    assert!(
        e.0[0].span.is_some(),
        "unsupported member type without a span: {e:?}"
    );
    // Extra member without a directive: default descriptor (unbounded), still prepares.
    let t = prepare(
        "struct P { x: f32, extra: vec3<f32> }\n@group(0) @binding(0) var<uniform> p: P;\n\
         fn field(c: LuxCtx) -> f32 { return p.x + p.extra.y; }\n",
    )
    .unwrap();
    assert!(t.descriptor().params.iter().any(|p| p.key == "extra"));
}

/// Random mutations of valid shaders (ASCII and multi-byte insertions, deletions, line
/// splices) never panic the reflection / rewrite / emission pipeline.
#[test]
fn mutated_sources_never_panic() {
    let seeds = [
        FIELD,
        "//! lux.input src : frame\nfn pixel(ctx: LuxCtx, i: u32) -> vec4<f32> {\n    return lux_load(src, i + 1u) * ctx.strand_u;\n}\n",
        "//! lux.output out : texture size(16, 8)\n//! lux.input t : texture\n@group(0) @binding(0) var t: texture_2d<f32>;\nfn image(uv: vec2<f32>, px: vec2<f32>) -> vec4<f32> {\n    return lux_sample_level(t, uv, px.x);\n}\n",
    ];
    let alphabet: Vec<char> = "abc(){}<>;:,.=+-*/!#\"'\n 0123456789_éλ😀\t//!lux.paramf32"
        .chars()
        .collect();
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    // `LUX_SHADER_FUZZ_ROUNDS` runs a longer campaign locally (the audit ran 50 000).
    let rounds = std::env::var("LUX_SHADER_FUZZ_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(600usize);
    for round in 0..rounds {
        let mut chars: Vec<char> = seeds[round % seeds.len()].chars().collect();
        for _ in 0..1 + rnd(6) {
            let at = rnd(chars.len() + 1);
            match rnd(3) {
                0 => chars.insert(at, alphabet[rnd(alphabet.len())]),
                1 if at < chars.len() => {
                    chars.remove(at);
                }
                _ => {
                    let line = [
                        "//! lux.param x : f32 = 1 range(0, 1)\n",
                        "//! lux.node loop_limit=7\n",
                        "//! lux.input q : frame\n",
                        "//! lux.output o : texture size(3, 3)\n",
                        "loop { }\n",
                    ][rnd(5)];
                    for (k, c) in line.chars().enumerate() {
                        chars.insert((at + k).min(chars.len()), c);
                    }
                }
            }
        }
        let src: String = chars.into_iter().collect();
        let report = reflect_source(&src);
        if let Some(t) = report.node_type
            && let Some(tpl) = &t.template
        {
            emit::emit_template(tpl, 3, emit::EmitBindings { group: 2, first: 0 })
                .unwrap_or_else(|e| panic!("emission failed for a prepared shader: {e}\n{src}"));
        } else {
            assert!(
                report.diagnostics.iter().any(Diagnostic::is_error),
                "rejected without an error: {src}"
            );
        }
    }
}

/// The prepared-type cache can be trimmed to the types a document uses (hot-reload edit
/// storms would otherwise grow it by every saved version); a trimmed type is prepared again,
/// identically, from its source.
#[test]
fn trimmed_types_are_prepared_again() {
    let a_src = FIELD.replace("acc * params.tint", "acc * 3.0 * params.tint");
    let b_src = FIELD.replace("acc * params.tint", "acc * 5.0 * params.tint");
    let a = prepare(&a_src).unwrap();
    let b = prepare(&b_src).unwrap();
    let (ta, tb) = (a.descriptor().ty.to_owned(), b.descriptor().ty.to_owned());
    assert!(cached(&ta).is_some() && cached(&tb).is_some());
    // Only this test's types are candidates (the caches are process-wide).
    let dropped = retain_types(|ty| ty != ta);
    assert_eq!(dropped, 1);
    assert!(cached(&ta).is_none());
    assert!(cached(&tb).is_some(), "kept types stay");
    let again = prepare(&a_src).unwrap();
    assert_eq!(again.descriptor().ty, ta);
    assert_eq!(again.semantic_hash, a.semantic_hash);
    let bind = emit::EmitBindings { group: 2, first: 0 };
    assert_eq!(
        emit::emit_template(again.template.as_ref().unwrap(), 0, bind).unwrap(),
        emit::emit_template(a.template.as_ref().unwrap(), 0, bind).unwrap()
    );
    // Type refs are collected from inline subgraph content too.
    let g: Graph = serde_json::from_value(serde_json::json!({
        "schema": "luxgraph/graph@1.0.0",
        "id": "01JSH0000000000000000GR001",
        "nodes": {
            "01JSH0000000000000000ND001": {"id": "01JSH0000000000000000ND001", "ty": ta, "params": {}},
            "01JSH0000000000000000ND002": {
                "id": "01JSH0000000000000000ND002", "ty": "lux.struct.subgraph@1", "params": {},
                "subgraph": {"Inline": {
                    "schema": "luxgraph/graph@1.0.0",
                    "id": "01JSH0000000000000000GR002",
                    "nodes": {"01JSH0000000000000000ND003": {"id": "01JSH0000000000000000ND003", "ty": tb, "params": {}}},
                    "edges": {}
                }}
            }
        },
        "edges": {}
    }))
    .unwrap();
    let refs = shader_type_refs([&g]);
    assert_eq!(refs.len(), 2);
    assert!(refs.contains(&ta) && refs.contains(&tb));
}

/// A construct left open at the end of the user's source (an edit in progress: `fn f(`,
/// an open block, an open block comment) swallows the generated call wrapper; the error is
/// still reported in the user's source, never as "in the generated call wrapper" at 1:1
/// (M1c-B1 audit: the live edit storm surfaced it).
#[test]
fn open_constructs_at_the_end_are_reported_in_the_user_source() {
    let body = "struct Params { x: f32 }\n@group(0) @binding(0) var<uniform> params: Params;\n\
                fn field(c: LuxCtx) -> f32 { return params.x; }\n";
    let tails = [
        "fn broken(",
        "fn broken(a: f32",
        "fn broken(a: f32) -> f32 {",
        "fn broken(a: f32) -> f32 { return a;",
        "struct Open {",
        "const k = (1.0",
        "/* an open block comment",
        "fn broken() { /* open",
        "@group(0)",
    ];
    let user_lines = u32::try_from(body.lines().count()).unwrap() + 1;
    for t in tails {
        let src = format!("{body}{t}");
        let e = prepare(&src).expect_err(t);
        let first =
            e.0.iter()
                .find(|x| x.is_error())
                .unwrap_or_else(|| panic!("{t}: {e:?}"));
        assert_eq!(first.code, "E0701", "{t}: {e:?}");
        assert!(
            !first.message.contains("generated call wrapper"),
            "{t}: {first:?}"
        );
        let span = first
            .span
            .as_deref()
            .copied()
            .unwrap_or_else(|| panic!("{t}: {first:?}"));
        assert!(
            span.line >= 4 && span.line <= user_lines,
            "{t}: the error is at the open construct (line 4): {first:?}"
        );
    }
}
