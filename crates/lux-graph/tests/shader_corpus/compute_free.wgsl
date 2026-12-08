//! lux.node name="Free compute"
@group(0) @binding(0) var<storage, read_write> data: array<f32>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    var i = 0u;
    while (i < 4u) { data[gid.x] += 1.0; i += 1u; }
}
