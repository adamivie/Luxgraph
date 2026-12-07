//! `layout_json` exporter (03 §19.2, schema `luxgraph/layout@1`): PixelTable + patch dump used by
//! `tools/lux-recv` to place received pixels spatially.
//!
//! The stage fills emitters, pixels and per-port pixel ranges; `lux-output` fills each wire's
//! protocol address (it alone knows universes/byte offsets), see [`WireAddress`].

use lux_core::id::ControllerId;
use lux_model::SchemaTag;
use lux_model::doc::stage::{EmitterId, Stage};
use lux_model::json_schema as js;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::patch::{PatchSegment, PatchTable};
use crate::pixel_table::PixelTable;

/// Kind and major of the layout file.
pub const LAYOUT_KIND: (&str, u32) = ("luxgraph/layout", 1);

/// Root of a layout file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[schemars(title = "layout")]
pub struct LayoutJson {
    /// `"luxgraph/layout@1.0.0"`.
    pub schema: SchemaTag,
    /// Pixel count.
    pub pixel_count: u32,
    /// Stage bounds `[min, max]`.
    pub bounds: [[f32; 3]; 2],
    /// Emitters in PixelTable order.
    pub emitters: Vec<LayoutEmitter>,
    /// Per pixel world position (metres, RH, Y up).
    pub pos: Vec<[f32; 3]>,
    /// Per pixel wire index within its emitter (`prop_local`).
    #[serde(default)]
    pub wire_index: Vec<u32>,
    /// Wire segments (one per contiguous pixel run on a port).
    pub wires: Vec<LayoutWire>,
}

/// An emitter entry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LayoutEmitter {
    /// Emitter id text (the ULID; fixtures are prefixed `fixture:`).
    pub id: String,
    /// Name.
    pub name: String,
    /// First pixel.
    pub first: u32,
    /// Pixel count.
    pub len: u32,
}

/// Where a wire segment's bytes live in the protocol.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireAddress {
    /// Not yet resolved (stage-only export).
    Unresolved,
    /// Universe-based (Art-Net / sACN): first byte at `universe`, 1-based `channel`.
    Universe {
        /// Universe.
        universe: u16,
        /// 1-based channel.
        channel: u16,
    },
    /// Byte-offset based (DDP).
    Bytes {
        /// Byte offset in the device stream.
        offset: u32,
    },
}

/// One contiguous pixel run on a controller port.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LayoutWire {
    /// Controller.
    #[schemars(with = "js::Ulid")]
    pub controller: ControllerId,
    /// Physical port number.
    pub port: u16,
    /// Wire node offset of the run's first node within the port (after nulls, gaps and
    /// `reverse`); lux-output turns it into the protocol address.
    #[serde(default)]
    pub node_offset: u32,
    /// Protocol name (`artnet`, `sacn`, `ddp`), filled by lux-output.
    pub protocol: String,
    /// First pixel (stream order).
    pub pixel_first: u32,
    /// Count.
    pub count: u32,
    /// +1 / −1.
    pub step: i8,
    /// Wire emitter order, e.g. `"GRB"`, `"GRBW"` (filled by lux-output).
    pub order: String,
    /// Bytes per pixel.
    pub bytes_per_px: u8,
    /// Protocol address.
    pub address: WireAddress,
}

/// Builds the stage part of the layout: emitters, positions and one wire per `Pixels` segment
/// of every patched port, with `protocol`/`order` empty, `bytes_per_px` 0 and
/// [`WireAddress::Unresolved`] (lux-output fills those).
#[must_use]
pub fn export_layout(stage: &Stage, table: &PixelTable, patch: &PatchTable) -> LayoutJson {
    let n = table.len as usize;
    let emitters = table
        .emitter_ids
        .iter()
        .zip(table.emitters.iter())
        .map(|(id, r)| {
            let (id, name) = match id {
                EmitterId::Prop(pid) => (
                    pid.to_string(),
                    stage
                        .props
                        .get(pid)
                        .map(|p| p.name.clone())
                        .unwrap_or_default(),
                ),
                EmitterId::Fixture(fid) => (format!("fixture:{fid}"), String::new()),
            };
            LayoutEmitter {
                id,
                name,
                first: r.first,
                len: r.len,
            }
        })
        .collect();
    let pos = table
        .pos
        .iter()
        .take(n)
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    let wire_index = table.topo.iter().take(n).map(|t| t[1]).collect();
    let mut wires = Vec::new();
    for c in &patch.controllers {
        for port in &c.ports {
            let mut offset = 0u32;
            for seg in &port.segments {
                if let PatchSegment::Pixels {
                    first, len, step, ..
                } = *seg
                {
                    wires.push(LayoutWire {
                        controller: c.id,
                        port: port.index,
                        node_offset: offset,
                        protocol: String::new(),
                        pixel_first: first,
                        count: len,
                        step,
                        order: String::new(),
                        bytes_per_px: 0,
                        address: WireAddress::Unresolved,
                    });
                }
                offset += seg.nodes();
            }
        }
    }
    LayoutJson {
        schema: SchemaTag::new(LAYOUT_KIND.0, LAYOUT_KIND.1, 0, 0),
        pixel_count: table.len,
        bounds: [table.bounds.min, table.bounds.max],
        emitters,
        pos,
        wire_index,
        wires,
    }
}

/// JSON Schema of the layout file (`luxgraph/layout@1`).
#[must_use]
pub fn layout_schema() -> schemars::Schema {
    let mut schema = schemars::schema_for!(LayoutJson);
    schema.insert(
        "$id".to_owned(),
        format!("{}/layout/1.json", js::ID_BASE).into(),
    );
    if let Some(props) = schema
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    {
        props.insert(
            "schema".to_owned(),
            serde_json::json!({
                "type": "string",
                "description": "Schema tag, `luxgraph/layout@1.<minor>.<patch>`",
                "pattern": js::tag_pattern(LAYOUT_KIND.0, LAYOUT_KIND.1),
            }),
        );
    }
    if let Some(defs) = schema
        .get_mut("$defs")
        .and_then(serde_json::Value::as_object_mut)
    {
        defs.remove("SchemaTag");
    }
    schema
}
