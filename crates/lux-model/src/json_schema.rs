//! JSON Schemas of the M0 project file kinds (06 §16.5), generated with `schemars` from the Rust
//! types, which are the source of truth.
//!
//! [`file_schemas`] returns one schema per kind; `docs/schema/<kind>-<major>.json` holds the
//! committed copies and the `json_schema` integration test checks they are up to date
//! (`LUX_BLESS_SCHEMAS=1 cargo test -p lux-model --test json_schema` rewrites them).
//!
//! Types owned by other agents that do not (yet) implement `JsonSchema` — 04's
//! `ControllerOutput`/`PortOutput`/`Grouping`, `lux-ic`'s `ColorOrder`, and the whole 02 graph and
//! 05 mixer bodies — are described by permissive placeholder schemas defined here. They keep
//! the envelope (`schema` tag, ids) strict and accept any body; their owners can replace a
//! placeholder by deriving `JsonSchema` on the real type.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};

use crate::document::ProjectMeta;
use crate::files::{ControllersFile, PropsFile, StageFile};
use crate::schema::kinds;

/// Placeholder `$id` base (06 §16.5: `https://luxgraph.dev/schema/<kind>/<major>.json`).
pub const ID_BASE: &str = "https://luxgraph.dev/schema";

/// One generated file schema.
#[derive(Clone, Debug)]
pub struct FileSchema {
    /// Kind, e.g. `"luxgraph/props"`.
    pub kind: &'static str,
    /// Major version described.
    pub major: u32,
    /// Suggested file name below `docs/schema/`, e.g. `props-1.json`.
    pub file_name: String,
    /// The schema document.
    pub schema: Schema,
}

/// Generates the schemas of every M0 file kind, in a fixed order.
#[must_use]
pub fn file_schemas() -> Vec<FileSchema> {
    vec![
        typed::<ProjectMeta>(kinds::PROJECT),
        typed::<StageFile>(kinds::STAGE),
        typed::<PropsFile>(kinds::PROPS),
        typed::<ControllersFile>(kinds::CONTROLLERS),
        envelope(
            kinds::GRAPH,
            "02 node graph (`content/graphs/<GraphId>.json`). Envelope only: the body schema is \
             owned by the graph subsystem.",
            &["schema", "id"],
        ),
        envelope(
            kinds::MIXER,
            "05 mixer (`performance/mixer.json`). Envelope only: the body schema is owned by the \
             mixer subsystem.",
            &["schema"],
        ),
    ]
}

/// Pattern a `schema` value must match for `kind` at `major`.
#[must_use]
pub fn tag_pattern(kind: &str, major: u32) -> String {
    let mut escaped = String::with_capacity(kind.len() + 8);
    for c in kind.chars() {
        if !c.is_ascii_alphanumeric() && c != '/' && c != '_' {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    format!(r"^{escaped}@{major}(\.[0-9]+){{0,2}}$")
}

fn short_name(kind: &str) -> &str {
    kind.rsplit_once('/').map_or(kind, |(_, k)| k)
}

fn tag_property(kind: &str, major: u32) -> serde_json::Value {
    serde_json::json!({
        "type": "string",
        "description": format!("Schema tag, `{kind}@{major}.<minor>.<patch>`; must be the first key"),
        "pattern": tag_pattern(kind, major),
    })
}

fn finish(mut schema: Schema, (kind, major): (&'static str, u32)) -> FileSchema {
    let name = short_name(kind);
    schema.insert(
        "$id".to_owned(),
        format!("{ID_BASE}/{name}/{major}.json").into(),
    );
    if let Some(props) = schema
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    {
        props.insert("schema".to_owned(), tag_property(kind, major));
    }
    // The generic tag definition is replaced by the kind-specific property above.
    if let Some(defs) = schema
        .get_mut("$defs")
        .and_then(serde_json::Value::as_object_mut)
    {
        defs.remove("SchemaTag");
    }
    FileSchema {
        kind,
        major,
        file_name: format!("{name}-{major}.json"),
        schema,
    }
}

fn typed<T: JsonSchema>(km: (&'static str, u32)) -> FileSchema {
    finish(schemars::schema_for!(T), km)
}

fn envelope(km: (&'static str, u32), description: &str, required: &[&str]) -> FileSchema {
    let schema = json_schema!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": short_name(km.0),
        "description": description,
        "type": "object",
        "required": required,
        "properties": {
            "id": { "$ref": "#/$defs/Ulid" }
        },
        "additionalProperties": true,
        "$defs": { "Ulid": ulid_value() }
    });
    finish(schema, km)
}

fn ulid_value() -> serde_json::Value {
    serde_json::json!({
        "type": "string",
        "description": "ULID, 26 characters of Crockford base32",
        "pattern": "^[0-7][0-9A-HJKMNP-TV-Za-hjkmnp-tv-z]{25}$"
    })
}

/// Schema stand-in for every `lux_core::Id<T>` (a ULID string).
#[derive(Debug)]
pub enum Ulid {}

impl JsonSchema for Ulid {
    fn schema_name() -> Cow<'static, str> {
        "Ulid".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        ulid_value()
            .try_into()
            .unwrap_or_else(|_| json_schema!({ "type": "string" }))
    }
}

/// Schema stand-in for `CompactString`/`SmolStr` text.
#[derive(Debug)]
pub enum Text {}

impl JsonSchema for Text {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> Cow<'static, str> {
        "Text".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({ "type": "string" })
    }
}

/// Schema stand-in for a 03 tag (`[a-z0-9_\-/.]+`).
#[derive(Debug)]
pub enum TagText {}

impl JsonSchema for TagText {
    fn schema_name() -> Cow<'static, str> {
        "Tag".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "Lowercase tag; `/` separates hierarchy levels (03 §7.3)",
            "pattern": r"^[a-z0-9_\-/.]+$"
        })
    }
}

macro_rules! foreign_object {
    ($(#[$m:meta])* $name:ident, $title:literal, $desc:literal) => {
        $(#[$m])*
        #[derive(Debug)]
        pub enum $name {}

        impl JsonSchema for $name {
            fn schema_name() -> Cow<'static, str> {
                $title.into()
            }

            fn json_schema(_: &mut SchemaGenerator) -> Schema {
                json_schema!({ "description": $desc })
            }
        }
    };
}

foreign_object!(
    /// Placeholder for 04 `ControllerOutput` (fields owned by the output subsystem).
    ControllerOutputSchema,
    "ControllerOutput",
    "04 controller output payload (protocol, interface, timing, pacing, sync, colour default, brightness); field schema owned by 04"
);
foreign_object!(
    /// Placeholder for 04 `PortOutput` (fields owned by the output subsystem).
    PortOutputSchema,
    "PortOutput",
    "04 port output payload (IC override, bit depth, brightness, colour profile, power); field schema owned by 04"
);
foreign_object!(
    /// Placeholder for 04 `Grouping`.
    GroupingSchema,
    "Grouping",
    "04 port grouping: \"None\" | {\"ControllerGroups\": n} | {\"ReplicateInStream\": n}"
);
foreign_object!(
    /// Placeholder for `lux_ic::ColorOrder`.
    ColorOrderSchema,
    "ColorOrder",
    "Wire colour order: \"Rgb\" | \"Rbg\" | \"Grb\" | \"Gbr\" | \"Brg\" | \"Bgr\" | {\"Custom\": [emitters]}"
);

foreign_object!(
    /// Placeholder for the stage `SelectionExpr` AST (03 §7.4; text form via `lux_stage::selection`).
    SelectionExprSchema,
    "SelectionExpr",
    "Selection AST (03 §7.4): \"All\" | \"None\" | {\"Emitter\": id} | {\"Tag\": pattern} | {\"Not\": expr} | {\"And\": [expr]} | {\"Or\": [expr]} | M1e atoms (Group, SubProp, Assembly, ModelType, Canvas, Saved, ControllerPort, Region, Strand, Slice, Diff)"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_pattern_escapes_and_matches() {
        let p = tag_pattern("luxgraph/color-profiles", 1);
        assert_eq!(p, r"^luxgraph/color\-profiles@1(\.[0-9]+){0,2}$");
    }

    #[test]
    fn every_kind_has_a_schema_with_tag_and_id() {
        let all = file_schemas();
        assert_eq!(all.len(), 6);
        for f in &all {
            let props = f.schema.get("properties").and_then(|p| p.as_object());
            let tag = props.and_then(|p| p.get("schema"));
            assert!(tag.is_some(), "{} has no schema property", f.kind);
            assert!(f.schema.get("$id").is_some());
            assert!(f.file_name.ends_with("-1.json"));
        }
    }
}
