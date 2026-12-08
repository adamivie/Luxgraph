//! Patch-mode wire types (M1e): 07 R10 test patterns and identify (`output.test_pattern`,
//! `output.identify`; the pattern enum is 04's `lux_output::test_pattern::TestPattern`,
//! mirrored here because `lux-api` does not depend on `lux-output`), 09 C.3 / R18 address
//! queries (`patch.lookup`, `patch.find`, `patch.summary`) and the 09 C.5 guardrails with
//! their one-click fixes (`patch.guardrails`, `patch.fix`).
//!
//! | Method | Params | Result | Permission |
//! |---|---|---|---|
//! | `output.test_pattern` | [`TestPatternParams`] | `{}` | `live.output` |
//! | `output.identify` | [`IdentifyParams`] | `{}` | `live.output` |
//! | `output.wire_byte` | [`WireByteParams`] | `{}` | `live.output` |
//! | `output.color_order.apply` | [`ColorOrderApplyParams`] | `ApplyResult` | `doc.edit` |
//! | `patch.lookup` | [`PatchLookupParams`] | [`PatchLookupResult`] | `read` |
//! | `patch.find` | [`PatchFindParams`] | [`PatchFindResult`] | `read` |
//! | `patch.summary` | [`PatchSummaryParams`] (`detail` adds runs and universe spans) | [`PatchSummaryResult`] | `read` |
//! | `patch.guardrails` | — | [`PatchGuardrailsResult`] | `read` |
//! | `patch.fix` | [`PatchFixParams`] | `ApplyResult` | `doc.edit` |
//!
//! The address queries answer from the installed show's output plan (an `AddressMap` the
//! engine builds lazily once per epoch on the Control thread, 09 C.3). Every result carries
//! the `epoch` it was computed from so a client can discard answers about an older plan.

use lux_core::id::{ControllerId, PropId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use specta_typescript::{Number, Unknown};

use crate::error::LuxError;
use crate::wire;

/// A test pattern (07 R10 / 04 §10.8.1; mirror of `lux_output::test_pattern::TestPattern`,
/// same JSON shape).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TestPattern {
    /// All red.
    SolidR,
    /// All green.
    SolidG,
    /// All blue.
    SolidB,
    /// All white channel (RGB fixtures show the folded white).
    SolidW,
    /// R, G, B, W on nodes 1–4 of every run, then repeat (colour-order check).
    ColorOrder,
    /// One lit node in eight, moving at `speed_hz` nodes per second.
    Chase {
        /// Nodes per second.
        speed_hz: f32,
    },
    /// Only node `k` (0-based within each run) lit white ("walk pixels", 09 C.4).
    SingleNode {
        /// Node index.
        k: u32,
    },
    /// Linear ramp black → white along each run (gamma check, 04 O25).
    GradientRamp,
    /// Port/pixel numbering: every 10th node green, every 100th red, others dim blue.
    Count,
    /// Full white (power test); needs `confirm`.
    FullWhite,
}

/// `output.test_pattern` params (07 R10, 04 `TestPatternRequest`): a Render-generated
/// master-frame override on the covered pixels, cleared by `on: false`, panic and blackout.
/// One overlay is active at a time; a new request replaces the previous one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct TestPatternParams {
    /// Controller (absent = every patched pixel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub controller: Option<ControllerId>,
    /// Physical port number (absent = the whole controller).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Restrict the overlay to this prop's pixels (M1c B6); `single_node.k` then counts the
    /// prop's wire nodes and the other patterns run along the prop's wire order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<IdentifyTarget>,
    /// Pattern (required when `on`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<TestPattern>,
    /// Start (default) or stop.
    #[serde(default = "yes")]
    pub on: bool,
    /// Confirm token, required for [`TestPattern::FullWhite`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirm: Option<String>,
    /// User-set level in `0..=1` (default 1). A multiplier, not a cap: no limiter is applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<f32>,
}

const fn yes() -> bool {
    true
}

impl TestPatternParams {
    /// Checks the request: a pattern when starting, a confirm token for
    /// [`TestPattern::FullWhite`], a level within `0..=1`, a port only with a controller.
    ///
    /// # Errors
    /// [`LuxError::InvalidParams`] naming the problem.
    pub fn validate(&self) -> Result<(), LuxError> {
        if self.port.is_some() && self.controller.is_none() {
            return Err(LuxError::invalid_params("`port` needs a `controller`"));
        }
        if self.target.is_some() && self.controller.is_some() {
            return Err(LuxError::invalid_params(
                "give a `controller` or a prop `target`, not both",
            ));
        }
        if let Some(l) = self.level
            && !(l.is_finite() && (0.0..=1.0).contains(&l))
        {
            return Err(LuxError::invalid_params("`level` must be within 0..=1"));
        }
        if !self.on {
            return Ok(());
        }
        match self.pattern {
            None => Err(LuxError::invalid_params("missing `pattern`")),
            Some(TestPattern::FullWhite) if self.confirm.as_deref().is_none_or(str::is_empty) => {
                Err(LuxError::invalid_params(
                    "the full_white power test needs a `confirm` token",
                ))
            }
            Some(TestPattern::Chase { speed_hz }) if !speed_hz.is_finite() => {
                Err(LuxError::invalid_params("`speed_hz` must be finite"))
            }
            Some(_) => Ok(()),
        }
    }
}

/// `output.identify` target other than a controller / port.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct IdentifyTarget {
    /// Prop whose pixels light up.
    #[specta(type = String)]
    #[schemars(with = "String")]
    pub prop: PropId,
}

/// `output.identify` params (07 R10). With `controller` (and optionally `port`) this is the
/// **emergency identify** on the Output thread (04 §10.8: a whole-device / whole-port blink
/// that works while Render is stalled). With `target.prop` the prop's pixels are lit by a
/// Render overlay (needs pixel identity). Stops after `duration_s` (default 10 s; `0` = until
/// `on: false`), on panic and on blackout.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct IdentifyParams {
    /// Controller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub controller: Option<ControllerId>,
    /// Physical port number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Prop target (instead of a controller).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<IdentifyTarget>,
    /// Start (default) or stop.
    #[serde(default = "yes")]
    pub on: bool,
    /// Auto-off after this many seconds (default 10; `0` keeps it on until stopped).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<f32>,
}

impl IdentifyParams {
    /// Default auto-off delay (07 §11.5: "auto-off after 10 s unless held").
    pub const DEFAULT_DURATION_S: f32 = 10.0;

    /// Checks the request: exactly one of `controller` / `target` when starting, a port only
    /// with a controller, a finite non-negative duration.
    ///
    /// # Errors
    /// [`LuxError::InvalidParams`] naming the problem.
    pub fn validate(&self) -> Result<(), LuxError> {
        if self.port.is_some() && self.controller.is_none() {
            return Err(LuxError::invalid_params("`port` needs a `controller`"));
        }
        if self.controller.is_some() && self.target.is_some() {
            return Err(LuxError::invalid_params(
                "give either `controller` or `target`, not both",
            ));
        }
        if self.on && self.controller.is_none() && self.target.is_none() {
            return Err(LuxError::invalid_params("missing `controller` or `target`"));
        }
        if let Some(d) = self.duration_s
            && !(d.is_finite() && d >= 0.0)
        {
            return Err(LuxError::invalid_params(
                "`duration_s` must be a non-negative number",
            ));
        }
        Ok(())
    }
}

/// An active Render overlay or emergency identify (`engine.status.overlays`, 04 §10.8.1).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ActiveOverlay {
    /// `"test_pattern"`, `"identify"` (emergency, Output) or `"identify_prop"` (Render).
    pub kind: String,
    /// Controller, if the overlay targets one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub controller: Option<ControllerId>,
    /// Port, if the overlay targets one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Prop, for prop identify.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub prop: Option<PropId>,
    /// Pattern of a test-pattern overlay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<TestPattern>,
}

/// `patch.lookup` params.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PatchLookupParams {
    /// PixelTable index.
    pub pixel: u32,
}

/// One contiguous part of a pixel on the wire (a split pixel has two).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct AddrPartInfo {
    /// Universe.
    pub universe: u16,
    /// 1-based first channel.
    pub channel: u16,
    /// Channels in this part.
    pub len: u8,
    /// Index into the wire colour order of the part's first channel.
    pub component0: u8,
}

/// Where a pixel lands (09 C.3 `PixelAddr` with names).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PixelAddrInfo {
    /// PixelTable index.
    pub pixel: u32,
    /// Emitter (prop) of the pixel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub prop: Option<PropId>,
    /// Prop name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prop_name: Option<String>,
    /// Node of the pixel within its prop (wire order).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prop_node: Option<u32>,
    /// Controller.
    #[specta(type = String)]
    #[schemars(with = "String")]
    pub controller: ControllerId,
    /// Controller name.
    pub controller_name: String,
    /// Physical port number.
    pub port: u16,
    /// Wire node on the port.
    pub node: u32,
    /// Universe parts (empty for byte-stream protocols).
    pub parts: Vec<AddrPartInfo>,
    /// Byte offset in the device stream (DDP and other byte-stream protocols).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte: Option<u32>,
    /// Bytes per pixel.
    pub bytes_per_px: u8,
    /// Wire colour order (`"GRB"`, `"RGBW"`).
    pub order: String,
}

/// `patch.lookup` result: the address, or `null` fields when the pixel is not patched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PatchLookupResult {
    /// Plan epoch the answer was computed from.
    #[specta(type = Number)]
    pub epoch: u64,
    /// The address (absent if the pixel is unpatched or not output).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addr: Option<PixelAddrInfo>,
}

/// `patch.find` params: `{controller?, universe, channel}` or `{controller, byte}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PatchFindParams {
    /// Controller (absent: the first controller using `universe`, in patch order).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub controller: Option<ControllerId>,
    /// Universe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub universe: Option<u16>,
    /// 1-based channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u16>,
    /// Byte offset of a byte-stream controller (with `controller`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte: Option<u32>,
}

/// `patch.find` result. `unused` is true when nothing is patched at the address.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PatchFindResult {
    /// Plan epoch the answer was computed from.
    #[specta(type = Number)]
    pub epoch: u64,
    /// Nothing is patched there.
    pub unused: bool,
    /// PixelTable index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel: Option<u32>,
    /// Prop of the pixel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub prop: Option<PropId>,
    /// Controller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub controller: Option<ControllerId>,
    /// Physical port number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Colour component letter (`"R"`, `"G"`, `"B"`, `"W"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    /// Wire colour order of the pixel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_order: Option<String>,
}

/// `patch.summary` params.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema,
)]
pub struct PatchSummaryParams {
    /// One controller (absent = all).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub controller: Option<ControllerId>,
    /// Add per-run rows to each port and channel spans to each universe (M1c B8).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub detail: bool,
}

/// Status of one document run in [`RunSummaryInfo`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// Sent.
    Ok,
    /// Overlaps channels of an earlier run and is not sent (S0806).
    Overlaps,
    /// Fewer nodes are sent than the run asks for (the string or the port ends first).
    Truncated,
    /// A deliberate copy (`mirror`) of pixels sent by an earlier run.
    Duplicate,
    /// Not sent: the controller is disabled or the emitter has no pixels.
    Disabled,
}

/// Kind of a document run.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunKind {
    /// A string of an emitter.
    String,
    /// Dark nodes.
    Gap,
}

/// Requested start address of a run (09 C.2).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunStartInfo {
    /// After the previous run.
    Auto,
    /// Pinned.
    Pin {
        /// Universe.
        universe: u16,
        /// 1-based channel.
        channel: u16,
    },
}

/// One document run of a port (`patch.summary {detail}`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct RunSummaryInfo {
    /// Index in the document `Port.runs`.
    pub index: u32,
    /// Kind.
    pub kind: RunKind,
    /// Prop of a string run.
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub prop: Option<PropId>,
    /// Prop name.
    pub prop_name: Option<String>,
    /// String index (wire order) of a string run.
    pub string: Option<u16>,
    /// Wire nodes.
    pub nodes: u32,
    /// Universe address of the first node.
    pub first: Option<AddrPartInfo>,
    /// Universe address of the last node.
    pub last: Option<AddrPartInfo>,
    /// Stream byte of the first node (byte-stream protocols).
    pub byte_first: Option<u32>,
    /// Stream byte of the last node.
    pub byte_last: Option<u32>,
    /// Requested start.
    pub start: RunStartInfo,
    /// Status.
    pub status: RunStatus,
}

/// Channels of one universe carrying consecutive pixels (`patch.summary {detail}`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct UniverseSpanInfo {
    /// 1-based first channel.
    pub first_channel: u16,
    /// Channels.
    pub len: u16,
    /// Prop of the first pixel.
    #[specta(type = Option<String>)]
    #[schemars(with = "Option<String>")]
    pub prop: Option<PropId>,
    /// Table pixel of the first channel.
    pub first_pixel: u32,
    /// Overlaps another span of the same universe.
    pub conflict: bool,
}

/// `output.wire_byte` params (M1c B7a, colour-order wizard): lights wire byte `byte` of the
/// port's first pixel at full level, bypassing the colour order; cleared by `on: false`,
/// blackout and panic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct WireByteParams {
    /// Controller.
    #[specta(type = String)]
    #[schemars(with = "String")]
    pub controller: ControllerId,
    /// Physical port number.
    pub port: u16,
    /// Wire byte of pixel 1 (0-based, `0..=3`).
    pub byte: u8,
    /// Start or stop.
    pub on: bool,
}

impl WireByteParams {
    /// Checks `byte`.
    ///
    /// # Errors
    /// [`LuxError::InvalidParams`].
    pub fn validate(&self) -> Result<(), LuxError> {
        if self.byte > 3 {
            return Err(LuxError::invalid_params("`byte` must be within 0..=3"));
        }
        Ok(())
    }
}

/// What the user saw for one wire byte (mirror of `lux_output::color_order::SeenColor`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SeenColor {
    /// Red.
    Red,
    /// Green.
    Green,
    /// Blue.
    Blue,
    /// White.
    White,
    /// Nothing lit.
    Nothing,
}

/// `output.color_order.apply` params (M1c B7b): the wizard answers, one per wire byte; the
/// derived order is written to the port's `color_order` as one undo entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ColorOrderApplyParams {
    /// Controller.
    #[specta(type = String)]
    #[schemars(with = "String")]
    pub controller: ControllerId,
    /// Physical port number.
    pub port: u16,
    /// One answer per wire byte, in wire order.
    pub answers: Vec<SeenColor>,
    /// Client sequence number for deduplication (01 §6.4).
    #[serde(default)]
    #[specta(type = Number)]
    pub seq: u64,
}

/// Occupancy of one port.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PortSummaryInfo {
    /// Physical port number.
    pub port: u16,
    /// Output pixels.
    pub pixels: u32,
    /// Address of the first pixel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<AddrPartInfo>,
    /// Address of the last pixel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<AddrPartInfo>,
    /// Document runs (with `detail`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<RunSummaryInfo>,
}

/// Channels used in one universe.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct UniverseUseInfo {
    /// Universe.
    pub universe: u16,
    /// Channels used.
    pub channels: u16,
    /// Channel spans in channel order (with `detail`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spans: Vec<UniverseSpanInfo>,
}

/// Per-controller occupancy (07 §11.4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct ControllerSummaryInfo {
    /// Controller.
    #[specta(type = String)]
    #[schemars(with = "String")]
    pub controller: ControllerId,
    /// Name.
    pub name: String,
    /// First and last universe (absent for byte-stream protocols).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub universes: Option<[u16; 2]>,
    /// Output pixels.
    pub pixels: u32,
    /// Channels (bytes) used.
    pub channels: u32,
    /// Ports in document order.
    pub ports: Vec<PortSummaryInfo>,
    /// Universe occupancy, ascending.
    pub universe_use: Vec<UniverseUseInfo>,
}

/// `patch.summary` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PatchSummaryResult {
    /// Plan epoch.
    #[specta(type = Number)]
    pub epoch: u64,
    /// One row per output controller in device order.
    pub controllers: Vec<ControllerSummaryInfo>,
}

/// A one-click fix of a guardrail.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PatchFixInfo {
    /// Button label (09 C.5 wording).
    pub label: String,
    /// The commands `patch.fix` applies as one undoable batch (`Command` JSON).
    #[specta(type = Vec<Unknown>)]
    pub commands: Vec<Value>,
}

/// A raised guardrail (09 C.5 S0806–S0809).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct GuardrailInfo {
    /// Diagnostic (code, severity, message, target).
    pub diagnostic: wire::Diagnostic,
    /// Fixes in button order.
    pub fixes: Vec<PatchFixInfo>,
}

/// `patch.guardrails` result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PatchGuardrailsResult {
    /// Plan epoch.
    #[specta(type = Number)]
    pub epoch: u64,
    /// Guardrails in plan order.
    pub guardrails: Vec<GuardrailInfo>,
}

/// `patch.fix` params: applies fix `fix` of the guardrail with `code` and `target` raised by
/// the installed plan, as one undoable batch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, specta::Type, JsonSchema)]
pub struct PatchFixParams {
    /// Guardrail code (`"S0806"` …).
    pub code: String,
    /// Diagnostic target (as reported by `patch.guardrails` / `diag`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Fix index in button order.
    pub fix: u32,
    /// Client sequence number for deduplication (01 §6.4).
    #[serde(default)]
    #[specta(type = Number)]
    pub seq: u64,
}

/// Patch-mode requests answered on the Control thread from the installed plan.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum PatchRequest {
    /// `patch.lookup`.
    Lookup(PatchLookupParams),
    /// `patch.find`.
    Find(PatchFindParams),
    /// `patch.summary`.
    Summary(PatchSummaryParams),
    /// `patch.guardrails`.
    Guardrails,
}

/// Colour letter of component `i` of a wire order (`"GRB"`, 1 → `"R"`).
#[must_use]
pub fn component_letter(order: &str, i: u8) -> Option<String> {
    order.chars().nth(usize::from(i)).map(String::from)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn test_pattern_json_matches_the_04_shape() {
        let p: TestPattern =
            serde_json::from_value(json!({"kind": "single_node", "k": 3})).unwrap();
        assert_eq!(p, TestPattern::SingleNode { k: 3 });
        assert_eq!(
            serde_json::to_value(TestPattern::SolidR).unwrap(),
            json!({"kind": "solid_r"})
        );
        let p: TestPatternParams =
            serde_json::from_value(json!({"pattern": {"kind": "count"}})).unwrap();
        assert!(p.on);
        assert_eq!(p.controller, None);
        let p: IdentifyParams = serde_json::from_value(json!({"on": false})).unwrap();
        assert!(!p.on);
        assert!(p.validate().is_ok());
    }

    #[test]
    fn validation() {
        let tp = |v: Value| serde_json::from_value::<TestPatternParams>(v).unwrap();
        assert!(
            tp(json!({"pattern": {"kind": "solid_r"}}))
                .validate()
                .is_ok()
        );
        assert!(tp(json!({})).validate().is_err());
        assert!(tp(json!({"on": false})).validate().is_ok());
        assert!(
            tp(json!({"pattern": {"kind": "full_white"}}))
                .validate()
                .is_err()
        );
        assert!(
            tp(json!({"pattern": {"kind": "full_white"}, "confirm": "yes"}))
                .validate()
                .is_ok()
        );
        assert!(
            tp(json!({"pattern": {"kind": "count"}, "level": 1.5}))
                .validate()
                .is_err()
        );
        assert!(
            tp(json!({"pattern": {"kind": "count"}, "port": 1}))
                .validate()
                .is_err()
        );
        let id = |v: Value| serde_json::from_value::<IdentifyParams>(v).unwrap();
        assert!(id(json!({})).validate().is_err());
        let c = "01JGD0000000000000000CT001";
        assert!(id(json!({"controller": c, "port": 0})).validate().is_ok());
        assert!(
            id(json!({"controller": c, "target": {"prop": "01JGD0000000000000000PR001"}}))
                .validate()
                .is_err()
        );
        assert!(
            id(json!({"controller": c, "duration_s": -1.0}))
                .validate()
                .is_err()
        );
    }

    #[test]
    fn component_letters() {
        assert_eq!(component_letter("GRB", 1).as_deref(), Some("R"));
        assert_eq!(component_letter("GRBW", 3).as_deref(), Some("W"));
        assert_eq!(component_letter("GRB", 3), None);
    }
}
