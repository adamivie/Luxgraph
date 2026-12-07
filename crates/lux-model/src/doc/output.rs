//! 04 data-only output document types (errata E3 `output_doc`), embedded in the 03 stage
//! document as `Controller.output` / `Port.output` and as stage-level colour profiles and power
//! model. Field specs are owned by 04 §3, §5, §6; `lux-output`/`lux-color` interpret them.
//!
//! Depends only on `lux-core` and `lux-ic` (errata E3). Re-exported as
//! `lux_stage::output_doc`.
//!
//! **Owner:** output agent. Skeleton by Foundation (M0 subset of variants; later variants are
//! listed in comments and added by the owner when their milestone arrives).

use std::net::IpAddr;

use lux_core::id::{ColorProfileId, Id};
use lux_ic::{BitDepth, ColorOrder, Emitter};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

/// Marker for sync-group ids.
#[derive(Debug)]
pub enum SyncGroupKind {}
/// Marker for PSU ids.
#[derive(Debug)]
pub enum PsuKind {}
/// Marker for injection-zone ids.
#[derive(Debug)]
pub enum InjectionZoneKind {}

/// Sync group id.
pub type SyncGroupId = Id<SyncGroupKind>;
/// PSU id.
pub type PsuId = Id<PsuKind>;
/// Injection zone id.
pub type InjectionZoneId = Id<InjectionZoneKind>;

/// Protocol / timing / colour payload of a controller (04 §3), embedded as `Controller.output`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ControllerOutput {
    /// Protocol and its settings.
    pub protocol: ProtocolSettings,
    /// Which NIC to send from (M0: `ByIp` or `Auto`).
    #[serde(default)]
    pub interface: InterfaceSel,
    /// Device timing.
    #[serde(default)]
    pub timing: DeviceTiming,
    /// Packet pacing.
    #[serde(default)]
    pub pacing: Pacing,
    /// Sync selection.
    #[serde(default)]
    pub sync: SyncSel,
    /// Colour profile inherited by ports.
    #[serde(default)]
    pub color_default: ColorProfileRef,
    /// Per-controller brightness (0..1 linear); live at `/outputs/{controllerId}/brightness`.
    #[serde(default = "one")]
    pub brightness: f32,
    // M1+: black_template, passthrough, health.
}

/// Network interface selection (04 §11).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum InterfaceSel {
    /// OS routing decides.
    #[default]
    Auto,
    /// By interface name (M1).
    ByName(String),
    /// By local IP (M0 static).
    ByIp(IpAddr),
    /// By MAC (M1).
    ByMac([u8; 6]),
}

/// When a device sends (01 §4.5, 04 §10).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DeviceTiming {
    /// Send every render frame at a fixed/adaptive offset.
    FrameLocked {
        /// Offset selection.
        offset: OffsetSel,
    },
    /// Own grid at `hz`.
    FreeRun {
        /// Rate.
        hz: f32,
    },
}

impl Default for DeviceTiming {
    fn default() -> Self {
        Self::FrameLocked {
            offset: OffsetSel::FixedUs(0),
        }
    }
}

/// Send offset after the frame deadline.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OffsetSel {
    /// Measured (M1).
    Adaptive,
    /// Fixed microseconds (M0).
    FixedUs(u32),
}

/// Packet pacing within a device send.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Pacing {
    /// All packets at the job time (M0).
    #[default]
    Burst,
    /// Spread over a fraction of the period (M1).
    Spread {
        /// Fraction of the period (0..0.9).
        window_frac: f32,
        /// Max packets per burst.
        max_burst: u16,
    },
}

/// Sync packet selection.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncSel {
    /// No sync.
    None,
    /// Protocol default group per interface.
    #[default]
    Auto,
    /// Explicit group.
    Group(SyncGroupId),
}

/// Protocol configuration (04 §3; one name, errata E3). M0: Art-Net, sACN, DDP.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
#[non_exhaustive]
pub enum ProtocolSettings {
    /// Art-Net 4.
    ArtNet(ArtNetSettings),
    /// sACN / E1.31.
    Sacn(SacnSettings),
    /// DDP.
    Ddp(DdpSettings),
    // M2+: KinetV1/V2, Tpm2Net, Opc, WledUdp, SerialTpm2, Adalight, EnttecPro, OpenDmx.
}

/// How a unicast-capable protocol reaches its receiver (ip/port from the 03 endpoint).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Destination {
    /// Unicast to the controller endpoint.
    #[default]
    Endpoint,
    /// Subnet broadcast of the selected interface.
    DirectedBroadcast,
    /// 255.255.255.255.
    LimitedBroadcast,
    /// Explicit unicast (non-controller senders).
    Unicast(IpAddr),
}

/// Universe packing conventions (no start universe: that is 03 `PortAddressing`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UniverseLayout {
    /// Channels per universe (≤ 512).
    #[serde(default = "default_channels")]
    pub channels_per_universe: u16,
    /// Allow a pixel to straddle universes (M0: false only).
    #[serde(default)]
    pub split_pixels: bool,
    /// RGB pixels per universe override (default 170).
    #[serde(default)]
    pub rgb_pixels_per_universe: Option<u16>,
    /// RGBW pixels per universe override (default 128).
    #[serde(default)]
    pub rgbw_pixels_per_universe: Option<u16>,
    /// Pad every universe to 512 channels.
    #[serde(default)]
    pub always_full_universe: bool,
    /// Where the next port's auto-addressed data starts (09 C.2). Default: a new universe.
    #[serde(default, skip_serializing_if = "PortAlignment::is_new_universe")]
    pub port_alignment: PortAlignment,
}

/// Auto-address packing between consecutive ports of a controller (09 C.2).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortAlignment {
    /// Each port starts on a fresh universe (most controllers; M0 behaviour).
    #[default]
    NewUniverse,
    /// The next port continues in the same universe right after the previous port's last
    /// channel (controllers with "continue universe" packing).
    Continue,
}

impl PortAlignment {
    /// True for [`PortAlignment::NewUniverse`] (serde helper: default keeps M0 bytes).
    #[must_use]
    pub fn is_new_universe(&self) -> bool {
        matches!(self, Self::NewUniverse)
    }
}

fn default_channels() -> u16 {
    512
}

impl Default for UniverseLayout {
    fn default() -> Self {
        Self {
            channels_per_universe: 512,
            split_pixels: false,
            rgb_pixels_per_universe: None,
            rgbw_pixels_per_universe: None,
            always_full_universe: false,
            port_alignment: PortAlignment::NewUniverse,
        }
    }
}

/// Art-Net settings.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtNetSettings {
    /// Destination.
    #[serde(default)]
    pub dest: Destination,
    /// Packing.
    #[serde(default)]
    pub layout: UniverseLayout,
    /// Use the sequence field.
    #[serde(default = "yes")]
    pub sequence: bool,
    /// Send ArtSync after each frame.
    #[serde(default)]
    pub sync: bool,
    /// Participate in ArtPoll (M1).
    #[serde(default = "yes")]
    pub poll: bool,
}

/// sACN transport.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SacnTransport {
    /// Multicast 239.255.{hi}.{lo}.
    #[default]
    Multicast,
    /// Unicast to the controller endpoint.
    Unicast,
}

/// sACN settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SacnSettings {
    /// Transport.
    #[serde(default)]
    pub transport: SacnTransport,
    /// Packing.
    #[serde(default)]
    pub layout: UniverseLayout,
    /// Priority 0..=200.
    #[serde(default = "default_priority")]
    pub priority: u8,
    /// Source name (default `"LuxGraph"`).
    #[serde(default)]
    pub source_name: Option<String>,
    /// Component id (default: engine CID).
    #[serde(default)]
    pub cid: Option<uuid::Uuid>,
    /// Sync universe (None = no sync).
    #[serde(default)]
    pub sync_universe: Option<u16>,
    /// Preview_Data option bit.
    #[serde(default)]
    pub preview: bool,
}

fn default_priority() -> u8 {
    100
}

/// DDP push behaviour.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PushMode {
    /// PUSH flag on the last packet of the frame.
    #[default]
    LastPacket,
    /// Separate broadcast push (M1).
    BroadcastPush,
}

/// DDP data-type selection.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DdpTypeSel {
    /// From the IC layout.
    #[default]
    Auto,
    /// Legacy 0x01 (RGB 8-bit).
    Legacy0x01,
    /// Explicit type byte.
    Explicit(u8),
}

/// DDP settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DdpSettings {
    /// Destination.
    #[serde(default)]
    pub dest: Destination,
    /// Max payload bytes per packet (default 1440).
    #[serde(default = "default_ddp_payload")]
    pub max_payload: u16,
    /// Data type.
    #[serde(default)]
    pub data_type: DdpTypeSel,
    /// Destination id (default 1).
    #[serde(default = "one_u8")]
    pub dest_id: u8,
    /// Include timecode.
    #[serde(default)]
    pub timecode: bool,
    /// Push mode.
    #[serde(default)]
    pub push: PushMode,
}

fn default_ddp_payload() -> u16 {
    1440
}

/// Grouping on a port (04 §4.6; type of 03 `Port.grouping`). M0: `None` only.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Grouping {
    /// No grouping.
    #[default]
    None,
    /// Controller replicates each sent pixel `n` times.
    ControllerGroups(u16),
    /// We replicate each pixel `n` times in the stream.
    ReplicateInStream(u16),
}

/// Bit-depth selection.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BitDepthSel {
    /// From IC / profile.
    #[default]
    Auto,
    /// 8-bit.
    B8,
    /// 16-bit.
    B16,
}

impl BitDepthSel {
    /// Resolves against an IC's wire depth.
    #[must_use]
    pub fn resolve(&self, ic: BitDepth) -> BitDepth {
        match self {
            Self::Auto => ic,
            Self::B8 => BitDepth::B8,
            Self::B16 => BitDepth::B16,
        }
    }
}

/// Override of IC properties on one port.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct IcOverride {
    /// Emitter list override.
    #[serde(default)]
    pub emitters: Option<SmallVec<[Emitter; 6]>>,
    /// Colour order override (prefer 03 `Port.color_order`).
    #[serde(default)]
    pub color_order: Option<ColorOrder>,
    /// Current per channel.
    #[serde(default)]
    pub ma_per_channel: Option<f32>,
}

/// Protocol/colour/power payload of a port (04 §3), embedded as `Port.output`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PortOutput {
    /// IC overrides.
    #[serde(default)]
    pub ic_override: Option<IcOverride>,
    /// Bit depth.
    #[serde(default)]
    pub bit_depth: BitDepthSel,
    /// Linear brightness 0..1; live at `/outputs/{controllerId}/ports/{portIndex}/brightness`.
    #[serde(default = "one")]
    pub brightness: f32,
    /// Colour profile (else the controller default).
    #[serde(default)]
    pub color: Option<ColorProfileRef>,
    /// Port fuse current.
    #[serde(default)]
    pub max_current_a: Option<f32>,
    /// Power injection zone.
    #[serde(default)]
    pub zone: Option<InjectionZoneId>,
    /// Priority class 0..7 for priority power limiting.
    #[serde(default)]
    pub priority_class: u8,
}

impl Default for PortOutput {
    fn default() -> Self {
        Self {
            ic_override: None,
            bit_depth: BitDepthSel::Auto,
            brightness: 1.0,
            color: None,
            max_current_a: None,
            zone: None,
            priority_class: 0,
        }
    }
}

/// Reference to a colour profile.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum ColorProfileRef {
    /// Built-in default profile (Native, Preserve, Accurate extraction, Linear encode).
    #[default]
    Default,
    /// Stage-level profile by id.
    Id(ColorProfileId),
    /// Inline profile.
    Inline(Box<ColorProfile>),
}

/// CIE xyY chromaticity + relative luminance.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Xyy {
    /// x.
    pub x: f32,
    /// y.
    pub y: f32,
    /// Relative luminance at full duty.
    pub big_y: f32,
}

/// Device calibration (stage 3). M0: `Native` only.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Calibration {
    /// Device primaries assumed Rec.709 (identity matrix).
    #[default]
    Native,
    /// Diagonal white balance (M1).
    Gains {
        /// Red gain.
        r: f32,
        /// Green gain.
        g: f32,
        /// Blue gain.
        b: f32,
    },
}

/// White point target.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum WhitePointSel {
    /// D65.
    #[default]
    D65,
    /// Device native.
    Native,
    /// Correlated colour temperature (K).
    Cct(f32),
    /// Chromaticity.
    Xy(f32, f32),
}

/// Gamut / over-range mapping (stage 4). M0: `Preserve` (default) and `Clip`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum GamutMode {
    /// Clamp per channel.
    Clip,
    /// Desaturate negatives toward luma; scale > 1 by 1/max.
    #[default]
    Preserve,
    /// Soft knee (M1).
    Knee {
        /// Knee start.
        start: f32,
    },
}

/// Emitter extraction mode (stage 5).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtractMode {
    /// Extra emitters only from explicit W.
    Off,
    /// Calibrated-vector subtraction (greedy; M0 default).
    #[default]
    Accurate,
    /// W = min(rgb), RGB kept (M1).
    Boost,
}

/// Extraction settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExtractionSettings {
    /// Mode.
    #[serde(default)]
    pub mode: ExtractMode,
    /// Amount 0..1 (live at `/outputs/{controllerId}/white_amount`, M1).
    #[serde(default = "one")]
    pub amount: f32,
    /// Greedy order of extra emitters.
    #[serde(default)]
    pub order: SmallVec<[Emitter; 4]>,
}

impl Default for ExtractionSettings {
    fn default() -> Self {
        Self {
            mode: ExtractMode::Accurate,
            amount: 1.0,
            order: SmallVec::new(),
        }
    }
}

/// Artistic look curve (stage 2, linear light). M0: `Identity`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum LookCurve {
    /// No change.
    #[default]
    Identity,
    /// `c^g` per channel (M1).
    Gamma(f32),
}

/// Receiver transfer curve (stage 10). M0: `Linear`, `ReceiverGamma`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum EncodeCurve {
    /// Receiver writes our value straight to PWM.
    #[default]
    Linear,
    /// Receiver applies `code^γ`; we send `duty^(1/γ)`.
    ReceiverGamma(f32),
    /// Measured table (M2).
    Lut(Vec<u16>),
}

/// Temporal dithering selection (M1; M0 always off).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum DitherSel {
    /// Auto (≥ 90 Hz and 8-bit).
    #[default]
    Auto,
    /// Off.
    Off,
    /// On above `min_hz`.
    On {
        /// Minimum send rate.
        min_hz: f32,
    },
}

/// Default of [`SafetyCaps::identify_max`]: full brightness (100 %).
pub const DEFAULT_IDENTIFY_MAX: f32 = 1.0;

/// Safety caps (stage 7).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SafetyCaps {
    /// Max duty per emitter slot.
    #[serde(default = "ones7")]
    pub max_duty: [f32; 7],
    /// Max Σ duty per pixel.
    #[serde(default)]
    pub max_pixel_sum: Option<f32>,
    /// Identify/test pattern brightness in `[0, 1]` (default [`DEFAULT_IDENTIFY_MAX`] = 1.0,
    /// full brightness: the user does not want brightness caps; the value stays adjustable).
    /// Always serialized, so a project that saved another value (e.g. the old default 0.25)
    /// keeps it.
    #[serde(default = "default_identify_max")]
    pub identify_max: f32,
}

impl Default for SafetyCaps {
    fn default() -> Self {
        Self {
            max_duty: [1.0; 7],
            max_pixel_sum: None,
            identify_max: DEFAULT_IDENTIFY_MAX,
        }
    }
}

/// A colour profile (04 §5).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ColorProfile {
    /// Id (unset for inline profiles).
    #[serde(default)]
    pub id: Option<ColorProfileId>,
    /// Name.
    #[serde(default)]
    pub name: String,
    /// Calibration.
    #[serde(default)]
    pub calibration: Calibration,
    /// White point.
    #[serde(default)]
    pub white_point: WhitePointSel,
    /// Gamut mapping.
    #[serde(default)]
    pub gamut: GamutMode,
    /// Extraction.
    #[serde(default)]
    pub extraction: ExtractionSettings,
    /// Receiver curve.
    #[serde(default)]
    pub encode: EncodeCurve,
    /// Look curve.
    #[serde(default)]
    pub look: LookCurve,
    /// Dithering.
    #[serde(default)]
    pub dither: DitherSel,
    /// Bit depth.
    #[serde(default)]
    pub bit_depth: BitDepthSel,
    /// Safety caps.
    #[serde(default)]
    pub caps: SafetyCaps,
}

/// Power limiting policy.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum LimitPolicy {
    /// Uniform scaling.
    #[default]
    Proportional,
    /// Lowest class first down to `floor`.
    Priority {
        /// Floor.
        floor: f32,
    },
}

/// A power supply.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Psu {
    /// Id.
    pub id: PsuId,
    /// Name.
    pub name: String,
    /// Voltage.
    pub voltage_v: f32,
    /// Rated current.
    pub rated_a: f32,
    /// Derating factor (default 0.8).
    pub derate: f32,
    /// Policy override.
    #[serde(default)]
    pub policy: Option<LimitPolicy>,
    /// Limiting enabled.
    pub enabled: bool,
}

/// A power injection zone.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InjectionZone {
    /// Id.
    pub id: InjectionZoneId,
    /// Name.
    pub name: String,
    /// Feeding PSU.
    pub psu: PsuId,
    /// Fuse / wire rating.
    #[serde(default)]
    pub max_a: Option<f32>,
}

/// Stage power model (04 §6; estimation/limiting is M3, data only in M0).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PowerModel {
    /// PSUs.
    #[serde(default)]
    pub psus: Vec<Psu>,
    /// Zones.
    #[serde(default)]
    pub zones: Vec<InjectionZone>,
    /// Global cap.
    #[serde(default)]
    pub global_cap_a: Option<f32>,
    /// Default policy.
    #[serde(default)]
    pub policy_default: LimitPolicy,
    /// Attack.
    #[serde(default)]
    pub attack_ms: f32,
    /// Release.
    #[serde(default = "default_release")]
    pub release_ms: f32,
}

impl Default for PowerModel {
    fn default() -> Self {
        Self {
            psus: Vec::new(),
            zones: Vec::new(),
            global_cap_a: None,
            policy_default: LimitPolicy::Proportional,
            attack_ms: 0.0,
            release_ms: 500.0,
        }
    }
}

fn one() -> f32 {
    1.0
}
fn one_u8() -> u8 {
    1
}
fn yes() -> bool {
    true
}
fn ones7() -> [f32; 7] {
    [1.0; 7]
}
fn default_identify_max() -> f32 {
    DEFAULT_IDENTIFY_MAX
}
fn default_release() -> f32 {
    500.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identify_max_defaults_to_full_and_keeps_saved_values() {
        let bits = |v: f32| v.to_bits();
        assert_eq!(bits(DEFAULT_IDENTIFY_MAX), bits(1.0));
        assert_eq!(
            bits(SafetyCaps::default().identify_max),
            bits(DEFAULT_IDENTIFY_MAX)
        );
        let missing: SafetyCaps = serde_json::from_str("{}").unwrap();
        assert_eq!(bits(missing.identify_max), bits(DEFAULT_IDENTIFY_MAX));
        // A project saved with the old default keeps it.
        let saved: SafetyCaps = serde_json::from_str(r#"{"identify_max":0.25}"#).unwrap();
        assert_eq!(bits(saved.identify_max), bits(0.25));
        let round = serde_json::to_string(&saved).unwrap();
        assert!(round.contains("\"identify_max\":0.25"), "{round}");
        // The default is always written too (no skip-if-default).
        let written = serde_json::to_string(&SafetyCaps::default()).unwrap();
        assert!(written.contains("\"identify_max\":1.0"), "{written}");
    }

    #[test]
    fn minimal_json_defaults() {
        let o: ControllerOutput =
            serde_json::from_str(r#"{"protocol":{"type":"ArtNet"}}"#).unwrap();
        let ProtocolSettings::ArtNet(a) = &o.protocol else {
            panic!("not artnet")
        };
        assert!(a.sequence && !a.sync);
        assert_eq!(a.layout.channels_per_universe, 512);
        assert_eq!(o.brightness, 1.0);
        assert_eq!(o.color_default, ColorProfileRef::Default);
        let d: DdpSettings = serde_json::from_str("{}").unwrap();
        assert_eq!((d.max_payload, d.dest_id), (1440, 1));
        let s: SacnSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(s.priority, 100);
    }
}
