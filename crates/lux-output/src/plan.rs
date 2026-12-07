//! Output plan (04 §4), M0 subset.
//!
//! [`compile_output_plan`] turns 03's [`PatchTable`] (errata E4) into per-device packet byte
//! ranges in one encoded arena:
//!
//! * universe protocols (Art-Net, sACN): pixels never straddle universes; pixels per universe
//!   are `floor(channels_per_universe / bytes_per_px)` or the `rgb_/rgbw_pixels_per_universe`
//!   override (defaults 170 RGB / 128 RGBW, 04 §4.5); one data packet per used universe;
//! * DDP: the device's ports form one byte stream (byte offset = running sum, 03 §12.2, 04
//!   §8.3b) cut into whole-pixel packets of at most `max_payload` bytes, push on the last;
//! * `Dark` patch segments (nulls, gaps, hidden nodes) advance the cursor and stay zero from
//!   the black template; `reverse` arrives already applied by 03.
//!
//! Content problems are diagnostics, never errors (spine principle 3): a broken port is dropped,
//! a broken device is dropped, the rest keeps running. Codes (04 §4.7):
//!
//! | Code | Severity | Meaning |
//! |---|---|---|
//! | E0400 | error | invalid or unsupported protocol / device settings (device dropped) |
//! | E0401 | error | overlapping channel ranges on a device (later port dropped) |
//! | E0402 | error | Art-Net port-address > 32767 (port dropped) |
//! | E0403 | error | sACN universe outside 1..=63999 (port dropped) |
//! | E0405 | error | patch refers to a controller/pixel that does not exist (dropped) |
//! | E0410 | error | unknown IC or invalid IC override / colour order (port dropped) |
//! | W0420 | warning | IC chain cannot refresh at the device rate (04 §15.4) |
//! | W0425 | warning | setting not supported in this milestone; a fallback is used |
//! | I0440 | info | pixels of the PixelTable that no output sends |
//! | I0441 | info | virtual controller (not sent) |
//!
//! E0400, E0405 (here: unknown controller), W0425 and I0441 are local refinements of 04 §4.7
//! for M0; the others are 04's codes.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::ops::Range;
use std::sync::Arc;

use lux_color::{ColorProgram, compile_color_program};
use lux_core::Diagnostic;
use lux_core::id::{ColorProfileId, ControllerId};
use lux_core::rt::SlotId;
use lux_core::time::Epoch;
use lux_ic::{BitDepth, ChannelLayout, Emitter, IcDb, IcSpec};
use lux_model::doc::output::{
    ColorProfile, ColorProfileRef, DdpTypeSel, Destination, DeviceTiming, Grouping, InterfaceSel,
    OffsetSel, Pacing, ProtocolSettings, SacnTransport, UniverseLayout,
};
use lux_model::doc::stage::{Controller, PortAddressing, Stage, Transport};
use lux_model::{ParamMetaRt, ParamPath, ParamTableBuilder};
use lux_stage::export::{LayoutJson, LayoutWire, WireAddress};
use lux_stage::{PatchController, PatchPort, PatchSegment, PatchTable, PixelTable};

use crate::encode::{
    ArtNetEncoder, DdpEncoder, EncodeError, EncoderKind, SacnEncoder, artnet, ddp, sacn,
};

/// Compiled plan of one epoch. Immutable; `Arc`-shared in `CompiledShow.output_plan` and in each
/// `FrameOut` of that epoch.
#[derive(Clone, Debug, Default)]
pub struct OutputPlan {
    /// Epoch this plan was compiled for.
    pub epoch: Epoch,
    /// Render rate the plan was compiled for (FrameLocked devices follow this grid).
    pub render_hz: f32,
    /// Devices (index = DeviceIdx).
    pub devices: Arc<[Arc<DevicePlan>]>,
    /// Deduplicated colour programs (index = `Segment.color`).
    pub color_programs: Arc<[Arc<ColorProgram>]>,
    /// Channel layouts (index = `Segment.layout`).
    pub layouts: Arc<[ChannelLayout]>,
    /// Brightness sources (index = `Segment.bright`).
    pub brightness: Arc<[BrightnessRt]>,
    /// All segments, sorted by `(device, dst)`.
    pub segments: Arc<[Segment]>,
    /// Encoded arena size.
    pub arena_bytes: u32,
    /// Diagnostics (E04xx / W04xx / I04xx).
    pub diagnostics: Arc<[Diagnostic]>,
    /// Statistics.
    pub stats: PlanStats,
}

impl OutputPlan {
    /// Index of the device of controller `id`.
    #[must_use]
    pub fn device_index(&self, id: ControllerId) -> Option<usize> {
        self.devices.iter().position(|d| d.id == id)
    }
}

/// Plan statistics.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanStats {
    /// Universes used.
    pub universes: u32,
    /// Packets per frame (data + sync).
    pub packets_per_frame: u32,
    /// Payload bytes per frame.
    pub bytes_per_frame: u32,
}

/// Brightness inputs of a segment: output · port live slots and a static prop factor (stage 1).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct BrightnessRt {
    /// `/outputs/{controllerId}/brightness`.
    pub controller: Option<SlotId>,
    /// `/outputs/{controllerId}/ports/{portIndex}/brightness`.
    pub port: Option<SlotId>,
    /// Constant factor.
    pub fixed: f32,
}

/// Device send timing (resolved).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DeviceTimingRt {
    /// Every render frame, `offset_ns` after the frame deadline.
    FrameLocked {
        /// Offset.
        offset_ns: u64,
    },
    /// Own grid.
    FreeRun {
        /// Period.
        period_ns: u64,
    },
}

/// Packet flags.
pub mod packet_flags {
    /// Last packet of the frame (DDP push).
    pub const LAST_OF_FRAME: u8 = 1 << 0;
}

/// One packet of a device frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PacketPlan {
    /// Header template range in `DevicePlan.header_templates`.
    pub hdr: Range<u32>,
    /// Payload range relative to `DevicePlan.payload.start`.
    pub payload: Range<u32>,
    /// Sequence counter this packet advances.
    pub seq_slot: u16,
    /// Universe (or 0).
    pub universe: u16,
    /// [`packet_flags`].
    pub flags: u8,
}

/// Where a port's node 0 sits and how its nodes advance (used to resolve wire addresses for
/// `layout_json`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortPlan {
    /// Physical port number.
    pub index: u16,
    /// Bytes per pixel.
    pub bytes_per_px: u8,
    /// Wire emitter order as letters (`"GRB"`, `"GRBW"`).
    pub order: String,
    /// Origin of node 0.
    pub origin: PortOrigin,
}

/// Address origin of a port's node 0.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PortOrigin {
    /// Universe space: node 0 at `(universe, byte offset ch)`; `cap` usable bytes per universe.
    Universe {
        /// Universe / port-address.
        universe: u32,
        /// 0-based byte offset in the universe.
        ch: u32,
        /// Usable bytes per universe (`pixels_per_universe · bytes_per_px`).
        cap: u32,
    },
    /// Byte stream (DDP): node 0 at byte `offset`.
    Bytes {
        /// Byte offset.
        offset: u32,
    },
}

impl PortOrigin {
    /// Address of node `n` (no-split placement, 04 §4.5) or `None` on overflow.
    #[must_use]
    pub fn node_address(&self, n: u32, bpp: u32) -> Option<NodeAddress> {
        match *self {
            Self::Bytes { offset } => {
                let off = u64::from(offset) + u64::from(n) * u64::from(bpp);
                u32::try_from(off).ok().map(NodeAddress::Bytes)
            }
            Self::Universe { universe, ch, cap } => {
                if bpp == 0 || cap < bpp {
                    return None;
                }
                let ppu = cap / bpp;
                let room0 = cap.saturating_sub(ch) / bpp;
                if n < room0 {
                    Some(NodeAddress::Universe {
                        universe,
                        ch: ch + n * bpp,
                    })
                } else {
                    let rest = n - room0;
                    Some(NodeAddress::Universe {
                        universe: universe.checked_add(1 + rest / ppu)?,
                        ch: (rest % ppu) * bpp,
                    })
                }
            }
        }
    }
}

/// A resolved node address.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NodeAddress {
    /// Universe and 0-based byte offset.
    Universe {
        /// Universe.
        universe: u32,
        /// 0-based byte offset.
        ch: u32,
    },
    /// Byte offset in the device stream.
    Bytes(u32),
}

/// One device (controller) in the plan.
#[derive(Clone, Debug)]
pub struct DevicePlan {
    /// Controller.
    pub id: ControllerId,
    /// Controller name (logs).
    pub name: String,
    /// Carry-over key (id + protocol + dest).
    pub key: u64,
    /// Encoder with static protocol config.
    pub protocol: EncoderKind,
    /// Destination (for sACN multicast: the first universe's group; see `packet_dests`).
    pub dest: SocketAddr,
    /// Per-packet destinations (sACN multicast: one group per universe); empty = all to
    /// `dest`.
    pub packet_dests: Box<[SocketAddr]>,
    /// Local interface address (static by IP in M0).
    pub local: Option<IpAddr>,
    /// Timing.
    pub timing: DeviceTimingRt,
    /// Pacing.
    pub pacing: Pacing,
    /// Region in the encoded arena.
    pub payload: Range<u32>,
    /// Packets in send order.
    pub packets: Box<[PacketPlan]>,
    /// Number of sequence counters used by `packets[*].seq_slot`.
    pub seq_slots: u16,
    /// Concatenated prefilled headers.
    pub header_templates: Box<[u8]>,
    /// Black template (len = payload len).
    pub black: Box<[u8]>,
    /// Sync packet template, if the device sends sync.
    pub sync_template: Option<Box<[u8]>>,
    /// Sync destination.
    pub sync_dest: Option<SocketAddr>,
    /// Refresh limit (IC chains and protocol).
    pub max_hz: f32,
    /// Port placement (layout export).
    pub ports: Box<[PortPlan]>,
}

impl DevicePlan {
    /// Destination of packet `i`.
    #[inline]
    #[must_use]
    pub fn packet_dest(&self, i: usize) -> SocketAddr {
        self.packet_dests.get(i).copied().unwrap_or(self.dest)
    }

    /// True for sACN devices (stream-terminated on shutdown/disarm).
    #[must_use]
    pub fn is_sacn(&self) -> bool {
        matches!(self.protocol, EncoderKind::Sacn(_))
    }
}

/// A run of pixels mapped to arena bytes (04 §4.4).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    /// First PixelTable index in stream order.
    pub pix_start: u32,
    /// +1 / −1.
    pub pix_step: i32,
    /// Pixels.
    pub count: u32,
    /// Absolute byte offset in the arena.
    pub dst: u32,
    /// Bytes per pixel in the stream.
    pub dst_stride: u16,
    /// Channel layout index.
    pub layout: u16,
    /// Colour program index.
    pub color: u16,
    /// Brightness index.
    pub bright: u16,
    /// Device index.
    pub device: u16,
}

/// Plan compile context.
#[derive(Debug)]
pub struct PlanCx<'a> {
    /// IC database.
    pub ics: &'a IcDb,
    /// Render rate (refresh validation, FrameLocked grid).
    pub render_hz: f32,
    /// Epoch being compiled.
    pub epoch: Epoch,
    /// sACN component id used when a controller sets none (engine CID, 04 §8.3.1);
    /// `None` = [`DEFAULT_SACN_CID`].
    pub sacn_cid: Option<uuid::Uuid>,
}

impl<'a> PlanCx<'a> {
    /// Context with the default sACN CID.
    #[must_use]
    pub fn new(ics: &'a IcDb, render_hz: f32, epoch: Epoch) -> Self {
        Self {
            ics,
            render_hz,
            epoch,
            sacn_cid: None,
        }
    }
}

/// CID used when neither the controller nor the engine provides one (M0 has no persisted engine
/// config). A fixed random v4 UUID.
pub const DEFAULT_SACN_CID: uuid::Uuid = uuid::Uuid::from_bytes([
    0x5f, 0x1c, 0x9a, 0x3e, 0x27, 0xd4, 0x4b, 0x6e, 0x9c, 0x02, 0x7b, 0x31, 0xe8, 0x55, 0xa0, 0x4d,
]);

/// Default sACN source name.
pub const DEFAULT_SOURCE_NAME: &str = "LuxGraph";

/// Default sACN sync universe when sync is requested without one (04 §8.3.2).
pub const DEFAULT_SACN_SYNC_UNIVERSE: u16 = 7962;

/// Alignment of device regions in the arena.
pub const ARENA_ALIGN: u32 = 64;

const ARTNET_MAX_UNIVERSE: u32 = artnet::PortAddress::MAX as u32;

fn controller_target(c: ControllerId) -> String {
    format!("/stage/controllers/{c}")
}

fn port_target(c: ControllerId, port: u16) -> String {
    format!("/stage/controllers/{c}/ports/{port}")
}

/// Compiles the output plan (04 §4.1, consuming 03's `PatchTable` per errata E4). Registers
/// the brightness params in `params`. Never fails: devices with errors are dropped from the plan
/// and reported in `OutputPlan.diagnostics` (spine principle 3).
///
/// One-shot form of [`OutputPlanner::compile`] (no cache carried between calls).
pub fn compile_output_plan(
    stage: &Stage,
    patch: &PatchTable,
    pixels: &PixelTable,
    params: &mut ParamTableBuilder,
    cx: &PlanCx<'_>,
) -> OutputPlan {
    OutputPlanner::new().compile(stage, patch, pixels, params, cx)
}

/// Dedupe key of a colour program: canonical profile JSON × channel layout.
type ProgramKey = (String, ChannelLayout);

/// Brightness inputs of one port before slot allocation: `(path, document value)` of the
/// output and port brightness params (04 §6, errata E8).
#[derive(Clone, Debug, PartialEq)]
struct LocalBright {
    controller: (ParamPath, f32),
    port: (ParamPath, f32),
}

/// One device compiled in isolation (04 §4.1 per `PatchController`): everything needed to place
/// it into a plan. Indices in `segments` (`layout`, `color`, `bright`) are local to the unit;
/// `dst` is relative to the device's arena region; `plan.payload` starts at 0.
#[derive(Debug)]
struct DeviceUnit {
    plan: DevicePlan,
    programs: Vec<(ProgramKey, Arc<ColorProgram>)>,
    layouts: Vec<ChannelLayout>,
    brightness: Vec<LocalBright>,
    segments: Vec<Segment>,
    stats: PlanStats,
}

/// Inputs that fully determine a [`DeviceUnit`] (compared exactly; no hashing shortcuts).
#[derive(Debug)]
struct UnitInputs {
    controller: Option<Controller>,
    patch: PatchController,
    pixels: u32,
    render_hz: u32,
    sacn_cid: Option<uuid::Uuid>,
    ics: usize,
}

impl UnitInputs {
    fn new(stage: &Stage, pc: &PatchController, pixels: &PixelTable, cx: &PlanCx<'_>) -> Self {
        Self {
            controller: stage.controllers.get(&pc.id).cloned(),
            patch: pc.clone(),
            pixels: pixels.len,
            render_hz: cx.render_hz.to_bits(),
            sacn_cid: cx.sacn_cid,
            ics: std::ptr::from_ref(cx.ics) as usize,
        }
    }

    fn matches(
        &self,
        stage: &Stage,
        pc: &PatchController,
        pixels: &PixelTable,
        cx: &PlanCx<'_>,
    ) -> bool {
        self.pixels == pixels.len
            && self.render_hz == cx.render_hz.to_bits()
            && self.sacn_cid == cx.sacn_cid
            && self.ics == std::ptr::from_ref(cx.ics) as usize
            && self.patch == *pc
            && self.controller.as_ref() == stage.controllers.get(&pc.id)
    }
}

/// A compiled unit with its inputs and diagnostics (without epoch).
#[derive(Debug)]
struct CachedUnit {
    inputs: UnitInputs,
    unit: Option<Arc<DeviceUnit>>,
    diagnostics: Arc<[Diagnostic]>,
    /// Colour profiles the unit resolved by id (a profile edit invalidates it).
    profiles: Vec<(ColorProfileId, Option<ColorProfile>)>,
    /// `(arena base, placed plan)` of the last assembly, reused when the base is unchanged so
    /// the `Arc<DevicePlan>` identity survives (04 §10.7 "unaffected devices").
    placed: Option<(u32, Arc<DevicePlan>)>,
}

/// Device-level counters of the last [`OutputPlanner::compile`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PlannerStats {
    /// Controllers compiled from scratch.
    pub compiled: u32,
    /// Controllers taken from the cache (inputs unchanged).
    pub reused: u32,
    /// Placed `DevicePlan`s whose `Arc` was reused (same unit, same arena base).
    pub plans_shared: u32,
}

/// Incremental output-plan compiler (04 §10.7, M1 "incremental per-device compile"): every
/// `PatchController` is compiled into a self-contained unit that is cached against its exact
/// inputs (controller document, patch entries, pixel count, render rate, engine CID, IC
/// database, referenced colour profiles). A recompile only rebuilds the units whose inputs
/// changed; assembly (arena placement, global dedupe of colour programs / layouts / brightness,
/// brightness slot allocation) is a cheap linear pass. Runs on the Compiler thread.
#[derive(Debug, Default)]
pub struct OutputPlanner {
    units: HashMap<ControllerId, CachedUnit>,
    programs: HashMap<ProgramKey, Arc<ColorProgram>>,
    stats: PlannerStats,
}

impl OutputPlanner {
    /// Empty planner.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Drops every cached unit (the next compile rebuilds every device).
    pub fn clear(&mut self) {
        self.units.clear();
        self.programs.clear();
    }

    /// Counters of the last compile.
    #[must_use]
    pub fn last_stats(&self) -> PlannerStats {
        self.stats
    }

    /// Compiles the plan of epoch `cx.epoch`, reusing cached units whose inputs are unchanged.
    /// Registers the brightness params in `params`. Same output as a from-scratch compile.
    pub fn compile(
        &mut self,
        stage: &Stage,
        patch: &PatchTable,
        pixels: &PixelTable,
        params: &mut ParamTableBuilder,
        cx: &PlanCx<'_>,
    ) -> OutputPlan {
        let mut stats = PlannerStats::default();
        let mut seen: Vec<ControllerId> = Vec::with_capacity(patch.controllers.len());
        for pc in &patch.controllers {
            seen.push(pc.id);
            let fresh = self.units.get(&pc.id).is_some_and(|c| {
                c.inputs.matches(stage, pc, pixels, cx)
                    && c.profiles
                        .iter()
                        .all(|(id, p)| stage.color_profiles.get(id) == p.as_ref())
            });
            if fresh {
                stats.reused += 1;
                continue;
            }
            stats.compiled += 1;
            let mut b = UnitBuilder {
                cx,
                stage,
                pixels,
                diags: Vec::new(),
                program_cache: &mut self.programs,
                programs: Vec::new(),
                layouts: Vec::new(),
                brightness: Vec::new(),
                profiles: Vec::new(),
            };
            let unit = b.compile_device(pc).map(Arc::new);
            let UnitBuilder {
                diags, profiles, ..
            } = b;
            self.units.insert(
                pc.id,
                CachedUnit {
                    inputs: UnitInputs::new(stage, pc, pixels, cx),
                    unit,
                    diagnostics: diags.into(),
                    profiles,
                    placed: None,
                },
            );
        }
        self.units.retain(|id, _| seen.contains(id));
        // Colour programs no unit references any more.
        let used: std::collections::HashSet<&ProgramKey> = self
            .units
            .values()
            .filter_map(|c| c.unit.as_ref())
            .flat_map(|u| u.programs.iter().map(|(k, _)| k))
            .collect();
        let keep: Vec<ProgramKey> = self
            .programs
            .keys()
            .filter(|k| used.contains(k))
            .cloned()
            .collect();
        self.programs.retain(|k, _| keep.contains(k));

        let mut asm = Assembler {
            cx,
            params,
            diags: Vec::new(),
            devices: Vec::new(),
            programs: Vec::new(),
            program_index: HashMap::new(),
            layouts: Vec::new(),
            brightness: Vec::new(),
            segments: Vec::new(),
            arena: 0,
            stats: PlanStats::default(),
            covered: vec![false; pixels.len as usize],
            slots: Vec::new(),
        };
        for pc in &patch.controllers {
            let Some(cached) = self.units.get_mut(&pc.id) else {
                continue;
            };
            asm.diags.extend(
                cached
                    .diagnostics
                    .iter()
                    .map(|d| d.clone().with_epoch(cx.epoch)),
            );
            let Some(unit) = cached.unit.clone() else {
                cached.placed = None;
                continue;
            };
            if asm.place(&unit, &mut cached.placed) {
                stats.plans_shared += 1;
            }
        }
        self.stats = stats;
        asm.finish()
    }
}

/// Per-device compile state.
struct UnitBuilder<'a, 'c> {
    cx: &'a PlanCx<'c>,
    stage: &'a Stage,
    pixels: &'a PixelTable,
    diags: Vec<Diagnostic>,
    program_cache: &'a mut HashMap<ProgramKey, Arc<ColorProgram>>,
    programs: Vec<(ProgramKey, Arc<ColorProgram>)>,
    layouts: Vec<ChannelLayout>,
    brightness: Vec<LocalBright>,
    profiles: Vec<(ColorProfileId, Option<ColorProfile>)>,
}

/// Plan assembly state (arena placement and global tables).
struct Assembler<'a, 'c> {
    cx: &'a PlanCx<'c>,
    params: &'a mut ParamTableBuilder,
    diags: Vec<Diagnostic>,
    devices: Vec<Arc<DevicePlan>>,
    programs: Vec<Arc<ColorProgram>>,
    program_index: HashMap<ProgramKey, u16>,
    layouts: Vec<ChannelLayout>,
    brightness: Vec<BrightnessRt>,
    segments: Vec<Segment>,
    arena: u32,
    stats: PlanStats,
    covered: Vec<bool>,
    /// Brightness slots allocated by this compile.
    slots: Vec<(ParamPath, SlotId)>,
}

/// Address space of a protocol.
#[derive(Copy, Clone, Debug)]
enum Space {
    /// Universes `first..=last`, packing `layout`.
    Universes { first: u32, last: u32, artnet: bool },
    /// One byte stream.
    Bytes,
}

/// A placed piece of a `Pixels` segment.
#[derive(Copy, Clone, Debug)]
struct Piece {
    /// Universe (0 for byte space).
    universe: u32,
    /// Byte offset in the universe / stream.
    off: u32,
    pix_start: u32,
    pix_step: i32,
    count: u32,
    stride: u16,
    layout: u16,
    color: u16,
    bright: u16,
}

/// Per-port resolved output config.
struct PortCfg {
    layout: ChannelLayout,
    layout_idx: u16,
    color: u16,
    bright: u16,
    ic: IcSpec,
}

/// Letters of a wire order (`layout_json`).
#[must_use]
pub fn order_letters(emitters: &[Emitter]) -> String {
    emitters
        .iter()
        .map(|e| match e {
            Emitter::R => 'R',
            Emitter::G => 'G',
            Emitter::B => 'B',
            Emitter::W => 'W',
            Emitter::Ww => 'Y',
            Emitter::Cw => 'C',
            Emitter::A => 'A',
            Emitter::Uv => 'U',
            Emitter::Lime => 'L',
            Emitter::Fixed(_) => 'X',
        })
        .collect()
}

/// Pixels per universe for a layout (04 §4.5, no split).
fn pixels_per_universe(l: &UniverseLayout, layout: &ChannelLayout) -> Result<u32, &'static str> {
    let bpp = u32::from(layout.bytes_per_px);
    if bpp == 0 {
        return Err("layout has no channels");
    }
    let cpu = u32::from(l.channels_per_universe);
    if cpu == 0 || cpu > 512 {
        return Err("channels_per_universe must be in 1..=512");
    }
    let colour = layout
        .emitters
        .iter()
        .filter(|e| !matches!(e, Emitter::Fixed(_)))
        .count();
    let over = match (colour, layout.depth) {
        (3, BitDepth::B8) => l.rgb_pixels_per_universe,
        (4, BitDepth::B8) => l.rgbw_pixels_per_universe,
        _ => None,
    };
    let ppu = match over {
        Some(n) => {
            let n = u32::from(n);
            if n == 0 || n * bpp > 512 {
                return Err("pixels-per-universe override does not fit 512 channels");
            }
            n
        }
        None => cpu / bpp,
    };
    if ppu == 0 {
        return Err("a pixel is larger than channels_per_universe");
    }
    Ok(ppu)
}

fn fnv1a(bytes: &[u8], mut h: u64) -> u64 {
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn lcm(a: u32, b: u32) -> u32 {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    if a == 0 || b == 0 {
        a.max(b)
    } else {
        a / gcd(a, b) * b
    }
}

/// Static protocol config of a device.
struct Proto {
    enc: EncoderKind,
    space: Space,
    layout: UniverseLayout,
    /// sACN multicast.
    multicast: bool,
    dest_sel: Destination,
    ddp_type: DdpTypeSel,
}

impl UnitBuilder<'_, '_> {
    fn error(&mut self, code: &'static str, msg: String, target: String) {
        self.diags
            .push(Diagnostic::error(code, msg).with_target(target));
    }

    fn warn(&mut self, code: &'static str, msg: String, target: String) {
        self.diags
            .push(Diagnostic::warning(code, msg).with_target(target));
    }

    fn proto(&mut self, c: &Controller) -> Option<Proto> {
        let target = controller_target(c.id);
        let p = match &c.output.protocol {
            ProtocolSettings::ArtNet(s) => Proto {
                enc: EncoderKind::ArtNet(ArtNetEncoder {
                    sequence: s.sequence,
                    sync: s.sync,
                }),
                space: Space::Universes {
                    first: 0,
                    last: ARTNET_MAX_UNIVERSE,
                    artnet: true,
                },
                layout: s.layout.clone(),
                multicast: false,
                dest_sel: s.dest.clone(),
                ddp_type: DdpTypeSel::Auto,
            },
            ProtocolSettings::Sacn(s) => Proto {
                enc: EncoderKind::Sacn(SacnEncoder {
                    cid: s.cid.or(self.cx.sacn_cid).unwrap_or(DEFAULT_SACN_CID),
                    source_name: s
                        .source_name
                        .clone()
                        .unwrap_or_else(|| DEFAULT_SOURCE_NAME.to_owned()),
                    priority: s.priority,
                    sync_universe: s.sync_universe.unwrap_or(0),
                    preview: s.preview,
                }),
                space: Space::Universes {
                    first: u32::from(sacn::UNIVERSE_MIN),
                    last: u32::from(sacn::UNIVERSE_MAX),
                    artnet: false,
                },
                layout: s.layout.clone(),
                multicast: s.transport == SacnTransport::Multicast,
                dest_sel: Destination::Endpoint,
                ddp_type: DdpTypeSel::Auto,
            },
            ProtocolSettings::Ddp(s) => Proto {
                enc: EncoderKind::Ddp(DdpEncoder {
                    max_payload: s.max_payload,
                    // Resolved once the layouts are known.
                    data_type: 0,
                    dest_id: s.dest_id,
                }),
                space: Space::Bytes,
                layout: UniverseLayout::default(),
                multicast: false,
                dest_sel: s.dest.clone(),
                ddp_type: s.data_type.clone(),
            },
            #[allow(unreachable_patterns)] // ProtocolSettings is #[non_exhaustive]
            _ => {
                self.error(
                    "E0400",
                    format!(
                        "controller {:?}: protocol not supported yet; not output",
                        c.name
                    ),
                    target,
                );
                return None;
            }
        };
        if let Err(e) = p.enc.validate() {
            let code = if matches!(e, EncodeError::InvalidUniverse(_)) {
                "E0403"
            } else {
                "E0400"
            };
            self.error(
                code,
                format!("controller {:?}: invalid protocol settings: {e}", c.name),
                target,
            );
            return None;
        }
        if let ProtocolSettings::Ddp(s) = &c.output.protocol
            && !matches!(s.push, lux_model::doc::output::PushMode::LastPacket)
        {
            self.warn(
                "W0425",
                format!(
                    "controller {:?}: DDP broadcast push is not supported yet; push on the last packet is used",
                    c.name
                ),
                target.clone(),
            );
        }
        if let ProtocolSettings::Ddp(s) = &c.output.protocol
            && s.timecode
        {
            self.warn(
                "W0425",
                format!(
                    "controller {:?}: DDP timecode is not supported yet; packets carry none",
                    c.name
                ),
                target.clone(),
            );
        }
        if p.layout.split_pixels {
            self.warn(
                "W0425",
                format!(
                    "controller {:?}: split_pixels is not supported yet; pixels never straddle universes",
                    c.name
                ),
                target,
            );
        }
        Some(p)
    }

    fn timing(&mut self, c: &Controller) -> Option<(DeviceTimingRt, f32)> {
        let target = controller_target(c.id);
        match &c.output.timing {
            DeviceTiming::FrameLocked { offset } => {
                let us = match offset {
                    OffsetSel::FixedUs(us) => *us,
                    OffsetSel::Adaptive => {
                        self.warn(
                            "W0425",
                            format!(
                                "controller {:?}: adaptive send offset is not supported yet; a fixed offset of 0 µs is used",
                                c.name
                            ),
                            target,
                        );
                        0
                    }
                };
                Some((
                    DeviceTimingRt::FrameLocked {
                        offset_ns: u64::from(us) * 1_000,
                    },
                    self.cx.render_hz,
                ))
            }
            DeviceTiming::FreeRun { hz } => {
                if !(hz.is_finite() && (0.1..=1_000.0).contains(hz)) {
                    self.error(
                        "E0400",
                        format!(
                            "controller {:?}: free-run rate {hz} Hz is outside 0.1..=1000; not output",
                            c.name
                        ),
                        target,
                    );
                    return None;
                }
                let period_ns = (1.0e9 / f64::from(*hz)).round() as u64;
                Some((DeviceTimingRt::FreeRun { period_ns }, *hz))
            }
        }
    }

    fn local(&mut self, c: &Controller) -> Option<IpAddr> {
        match &c.output.interface {
            InterfaceSel::Auto => None,
            InterfaceSel::ByIp(ip) => Some(*ip),
            InterfaceSel::ByName(_) | InterfaceSel::ByMac(_) => {
                self.warn(
                    "W0425",
                    format!(
                        "controller {:?}: interface selection by name/MAC is not supported yet; the OS route is used",
                        c.name
                    ),
                    controller_target(c.id),
                );
                None
            }
        }
    }

    fn dest(
        &mut self,
        c: &Controller,
        p: &Proto,
        ip: IpAddr,
        port: u16,
        local: Option<IpAddr>,
    ) -> SocketAddr {
        let ip = match &p.dest_sel {
            Destination::Endpoint => ip,
            Destination::Unicast(u) => *u,
            Destination::LimitedBroadcast => IpAddr::V4(Ipv4Addr::BROADCAST),
            Destination::DirectedBroadcast => {
                if let Some(b) = crate::net::directed_broadcast(local, ip) {
                    IpAddr::V4(b)
                } else {
                    self.warn(
                        "W0425",
                        format!(
                            "controller {:?}: the subnet broadcast address could not be determined; 255.255.255.255 is used",
                            c.name
                        ),
                        controller_target(c.id),
                    );
                    IpAddr::V4(Ipv4Addr::BROADCAST)
                }
            }
        };
        SocketAddr::new(ip, port)
    }

    fn resolve_profile(&mut self, c: &Controller, pp: &PatchPort) -> ColorProfile {
        let r = pp
            .params
            .output
            .color
            .clone()
            .unwrap_or_else(|| c.output.color_default.clone());
        match r {
            ColorProfileRef::Default => ColorProfile::default(),
            ColorProfileRef::Inline(p) => *p,
            ColorProfileRef::Id(id) => {
                let found = self.stage.color_profiles.get(&id).cloned();
                if !self.profiles.iter().any(|(k, _)| *k == id) {
                    self.profiles.push((id, found.clone()));
                }
                if let Some(p) = found {
                    p
                } else {
                    self.warn(
                        "W0425",
                        format!("colour profile {id} does not exist; the default profile is used"),
                        port_target(c.id, pp.index),
                    );
                    ColorProfile::default()
                }
            }
        }
    }

    fn port_cfg(&mut self, c: &Controller, pp: &PatchPort) -> Option<PortCfg> {
        let target = port_target(c.id, pp.index);
        let Some(ic_name) = pp.params.ic.clone() else {
            self.error(
                "E0410",
                format!(
                    "controller {:?} port {}: no IC set; the port is not output",
                    c.name, pp.index
                ),
                target,
            );
            return None;
        };
        let Some(base) = self.cx.ics.get(&ic_name) else {
            self.error(
                "E0410",
                format!(
                    "controller {:?} port {}: unknown IC {ic_name:?}; the port is not output",
                    c.name, pp.index
                ),
                target,
            );
            return None;
        };
        let mut ic = base.clone();
        let ov = pp.params.output.ic_override.clone().unwrap_or_default();
        if let Some(em) = ov.emitters {
            ic.emitters = em;
            ic.pixels_per_ic = 1;
        }
        if let Some(ma) = ov.ma_per_channel {
            ic.ma_per_channel = ma;
        }
        if let Err(e) = ic.validate() {
            self.error(
                "E0410",
                format!(
                    "controller {:?} port {}: invalid IC override: {e}; the port is not output",
                    c.name, pp.index
                ),
                target,
            );
            return None;
        }
        let order = pp.params.color_order.clone().or(ov.color_order);
        let mut depth = pp.params.output.bit_depth.resolve(ic.wire_depth);
        if depth != BitDepth::B8 {
            self.warn(
                "W0425",
                format!(
                    "controller {:?} port {}: 16-bit output is not supported yet; 8-bit is sent",
                    c.name, pp.index
                ),
                target.clone(),
            );
            depth = BitDepth::B8;
        }
        let layout = match ic.layout(order.as_ref(), Some(depth)) {
            Ok(l) => l,
            Err(e) => {
                self.error(
                    "E0410",
                    format!(
                        "controller {:?} port {}: colour order does not fit IC {:?}: {e}; the port is not output",
                        c.name, pp.index, ic.id.as_str()
                    ),
                    target,
                );
                return None;
            }
        };
        if pp.params.grouping != Grouping::None {
            self.warn(
                "W0425",
                format!(
                    "controller {:?} port {}: grouping is not supported yet; pixels are sent ungrouped",
                    c.name, pp.index
                ),
                target.clone(),
            );
        }
        // Colour program (deduplicated by profile × layout).
        let profile = self.resolve_profile(c, pp);
        let key = (
            serde_json::to_string(&profile).unwrap_or_default(),
            layout.clone(),
        );
        let color = if let Some(i) = self.programs.iter().position(|(k, _)| *k == key) {
            i
        } else {
            let cached = self.program_cache.get(&key).cloned();
            let prog = if let Some(p) = cached {
                p
            } else {
                match compile_color_program(&profile, &ic, &layout) {
                    Ok(p) => {
                        let p = Arc::new(p);
                        self.program_cache.insert(key.clone(), Arc::clone(&p));
                        p
                    }
                    Err(e) => {
                        self.warn(
                            "W0425",
                            format!(
                                "controller {:?} port {}: {e}; the default colour profile is used",
                                c.name, pp.index
                            ),
                            target.clone(),
                        );
                        match compile_color_program(&ColorProfile::default(), &ic, &layout) {
                            // Not cached: the fallback must re-warn whenever it is used.
                            Ok(p) => Arc::new(p),
                            Err(e) => {
                                self.error(
                                    "E0410",
                                    format!(
                                        "controller {:?} port {}: IC layout cannot be encoded: {e}; the port is not output",
                                        c.name, pp.index
                                    ),
                                    target,
                                );
                                return None;
                            }
                        }
                    }
                }
            };
            self.programs.push((key, prog));
            self.programs.len() - 1
        };
        let Ok(color) = u16::try_from(color) else {
            self.error("E0400", "too many colour programs".into(), target);
            return None;
        };
        let layout_idx = if let Some(i) = self.layouts.iter().position(|l| *l == layout) {
            i
        } else {
            self.layouts.push(layout.clone());
            self.layouts.len() - 1
        };
        let Ok(layout_idx) = u16::try_from(layout_idx) else {
            self.error("E0400", "too many channel layouts".into(), target);
            return None;
        };
        // Brightness: output · port (stage 1, errata E8); slots are allocated at assembly.
        let lb = LocalBright {
            controller: (ParamPath::output_brightness(c.id), c.output.brightness),
            port: (
                ParamPath::port_brightness(c.id, pp.index),
                pp.params.output.brightness,
            ),
        };
        let bright = if let Some(i) = self.brightness.iter().position(|b| *b == lb) {
            i
        } else {
            self.brightness.push(lb);
            self.brightness.len() - 1
        };
        let Ok(bright) = u16::try_from(bright) else {
            self.error("E0400", "too many brightness entries".into(), target);
            return None;
        };
        Some(PortCfg {
            layout,
            layout_idx,
            color,
            bright,
            ic,
        })
    }
}

impl Assembler<'_, '_> {
    fn existing_slot(&self, path: &ParamPath) -> Option<SlotId> {
        self.slots.iter().find(|(p, _)| p == path).map(|(_, s)| *s)
    }

    /// Slot of a brightness param (allocated once per path); on failure the document value is
    /// folded into `fixed`.
    fn brightness_slot(&mut self, path: &ParamPath, doc: f32, fixed: &mut f32) -> Option<SlotId> {
        let meta = ParamMetaRt::scalar(0.0, 1.0, 0.0);
        // The same controller path is requested by every port of the controller.
        if let Some(slot) = self.existing_slot(path) {
            return Some(slot);
        }
        match self.params.insert(path.clone(), meta, [doc, 0.0, 0.0, 0.0]) {
            Ok(slot) => {
                self.slots.push((path.clone(), slot));
                Some(slot)
            }
            Err(e) => {
                self.diags.push(
                    Diagnostic::warning(
                        "W0425",
                        format!("brightness parameter {path} is not live: {e}"),
                    )
                    .with_target(path.as_str().to_owned())
                    .with_epoch(self.cx.epoch),
                );
                *fixed *= meta.clamp([doc; 4])[0];
                None
            }
        }
    }

    /// Places `unit` at the end of the arena, mapping its local tables to the plan's. Reuses
    /// `placed` when the arena base is unchanged (returns true then).
    fn place(&mut self, unit: &DeviceUnit, placed: &mut Option<(u32, Arc<DevicePlan>)>) -> bool {
        let target = controller_target(unit.plan.id);
        let len = unit.plan.payload.end - unit.plan.payload.start;
        let base = self.arena.div_ceil(ARENA_ALIGN) * ARENA_ALIGN;
        let Some(end) = base.checked_add(len) else {
            self.diags.push(
                Diagnostic::error("E0400", "encoded arena exceeds 4 GiB".to_owned())
                    .with_target(target)
                    .with_epoch(self.cx.epoch),
            );
            return false;
        };
        let Ok(dev_idx) = u16::try_from(self.devices.len()) else {
            self.diags.push(
                Diagnostic::error("E0400", "too many devices".to_owned())
                    .with_target(target)
                    .with_epoch(self.cx.epoch),
            );
            return false;
        };
        // Local → plan indices.
        let mut color_map: Vec<u16> = Vec::with_capacity(unit.programs.len());
        for (key, prog) in &unit.programs {
            let i = if let Some(&i) = self.program_index.get(key) {
                i
            } else {
                let i = u16::try_from(self.programs.len()).unwrap_or(u16::MAX);
                self.programs.push(Arc::clone(prog));
                self.program_index.insert(key.clone(), i);
                i
            };
            color_map.push(i);
        }
        let layout_map: Vec<u16> = unit
            .layouts
            .iter()
            .map(|l| {
                let i = if let Some(i) = self.layouts.iter().position(|x| x == l) {
                    i
                } else {
                    self.layouts.push(l.clone());
                    self.layouts.len() - 1
                };
                u16::try_from(i).unwrap_or(u16::MAX)
            })
            .collect();
        let mut bright_map: Vec<u16> = Vec::with_capacity(unit.brightness.len());
        for lb in &unit.brightness {
            let mut fixed = 1.0f32;
            let controller = self.brightness_slot(&lb.controller.0, lb.controller.1, &mut fixed);
            let port = self.brightness_slot(&lb.port.0, lb.port.1, &mut fixed);
            let rt = BrightnessRt {
                controller,
                port,
                fixed,
            };
            let i = if let Some(i) = self.brightness.iter().position(|b| *b == rt) {
                i
            } else {
                self.brightness.push(rt);
                self.brightness.len() - 1
            };
            bright_map.push(u16::try_from(i).unwrap_or(u16::MAX));
        }
        for seg in &unit.segments {
            let map = |m: &[u16], i: u16| m.get(usize::from(i)).copied().unwrap_or(u16::MAX);
            self.segments.push(Segment {
                dst: base + seg.dst,
                layout: map(&layout_map, seg.layout),
                color: map(&color_map, seg.color),
                bright: map(&bright_map, seg.bright),
                device: dev_idx,
                ..*seg
            });
            for k in 0..seg.count {
                let px = i64::from(seg.pix_start) + i64::from(seg.pix_step) * i64::from(k);
                if let Some(c) = usize::try_from(px)
                    .ok()
                    .and_then(|i| self.covered.get_mut(i))
                {
                    *c = true;
                }
            }
        }
        self.arena = end;
        self.stats.universes += unit.stats.universes;
        self.stats.packets_per_frame += unit.stats.packets_per_frame;
        self.stats.bytes_per_frame += unit.stats.bytes_per_frame;

        match placed {
            Some((b, plan)) if *b == base => {
                self.devices.push(Arc::clone(plan));
                true
            }
            _ => {
                let plan = Arc::new(DevicePlan {
                    payload: base..end,
                    ..unit.plan.clone()
                });
                *placed = Some((base, Arc::clone(&plan)));
                self.devices.push(plan);
                false
            }
        }
    }

    fn finish(mut self) -> OutputPlan {
        let uncovered = self.covered.iter().filter(|c| !**c).count();
        if uncovered > 0 {
            self.diags.push(
                Diagnostic::info(
                    "I0440",
                    format!(
                        "{uncovered} of {} pixel(s) are not sent by any output",
                        self.covered.len()
                    ),
                )
                .with_epoch(self.cx.epoch),
            );
        }
        self.segments.sort_by_key(|s| (s.device, s.dst));
        OutputPlan {
            epoch: self.cx.epoch,
            render_hz: self.cx.render_hz,
            devices: self.devices.into(),
            color_programs: self.programs.into(),
            layouts: self.layouts.into(),
            brightness: self.brightness.into(),
            segments: self.segments.into(),
            arena_bytes: self.arena.div_ceil(ARENA_ALIGN) * ARENA_ALIGN,
            diagnostics: self.diags.into(),
            stats: self.stats,
        }
    }
}

/// Placement state of a universe-space device.
#[derive(Default)]
struct UniverseUse {
    /// Byte intervals `[a, b)` per universe.
    used: BTreeMap<u32, Vec<(u32, u32)>>,
}

impl UniverseUse {
    fn overlaps(&self, u: u32, a: u32, b: u32) -> bool {
        self.used
            .get(&u)
            .is_some_and(|v| v.iter().any(|&(x, y)| a < y && x < b))
    }
}

impl UnitBuilder<'_, '_> {
    #[allow(clippy::too_many_lines)] // one linear pass over the device; split would obscure it
    fn compile_device(&mut self, pc: &PatchController) -> Option<DeviceUnit> {
        let target = controller_target(pc.id);
        let Some(c) = self.stage.controllers.get(&pc.id) else {
            self.error(
                "E0405",
                format!("patch refers to controller {} which does not exist", pc.id),
                target,
            );
            return None;
        };
        if !c.enabled {
            return None;
        }
        let (ip, port_override) = match c.transport {
            Transport::Udp { ip, port } => (ip, port),
            Transport::Virtual => {
                self.diags.push(
                    Diagnostic::info(
                        "I0441",
                        format!("controller {:?} is virtual and is not sent", c.name),
                    )
                    .with_target(target),
                );
                return None;
            }
            #[allow(unreachable_patterns)] // Transport is #[non_exhaustive]
            _ => {
                self.error(
                    "E0400",
                    format!(
                        "controller {:?}: transport not supported yet; not output",
                        c.name
                    ),
                    target,
                );
                return None;
            }
        };
        let mut proto = self.proto(c)?;
        let (timing, rate_hz) = self.timing(c)?;
        let local = self.local(c);
        let pacing = match c.output.pacing {
            Pacing::Burst => Pacing::Burst,
            Pacing::Spread { .. } => {
                self.warn(
                    "W0425",
                    format!(
                        "controller {:?}: spread pacing is not supported yet; packets are sent in a burst",
                        c.name
                    ),
                    target.clone(),
                );
                Pacing::Burst
            }
        };
        if proto.multicast && local.is_some_and(|l| l.is_ipv6()) {
            self.error(
                "E0400",
                format!(
                    "controller {:?}: sACN multicast over IPv6 is not supported yet; not output",
                    c.name
                ),
                target,
            );
            return None;
        }

        let mut pieces: Vec<Piece> = Vec::new();
        let mut port_plans: Vec<PortPlan> = Vec::new();
        let mut max_hz = f32::INFINITY;
        let mut uses = UniverseUse::default();
        let mut cursor_u: (u32, u32) = match proto.space {
            Space::Universes { first, .. } => (first, 0),
            Space::Bytes => (0, 0),
        };
        let mut cursor_b: u64 = 0;
        let mut bpp_lcm = 1u32;
        let mut colour_counts: Vec<usize> = Vec::new();

        for pp in &pc.ports {
            let ptarget = port_target(c.id, pp.index);
            let Some(cfg) = self.port_cfg(c, pp) else {
                continue;
            };
            let bpp = u32::from(cfg.layout.bytes_per_px);
            let colour = cfg
                .layout
                .emitters
                .iter()
                .filter(|e| !matches!(e, Emitter::Fixed(_)))
                .count();
            let mut local_pieces: Vec<Piece> = Vec::new();
            let mut ok = true;
            let make_piece = |seg: &PatchSegment, done: u32, take: u32, universe: u32, off: u32| {
                let PatchSegment::Pixels { step, .. } = *seg else {
                    return None;
                };
                Some(Piece {
                    universe,
                    off,
                    pix_start: seg.pixel_at(done)?,
                    pix_step: if step >= 0 { 1 } else { -1 },
                    count: take,
                    stride: u16::from(cfg.layout.bytes_per_px),
                    layout: cfg.layout_idx,
                    color: cfg.color,
                    bright: cfg.bright,
                })
            };
            let origin = match proto.space {
                Space::Universes {
                    first,
                    last,
                    artnet,
                } => {
                    let ppu = match pixels_per_universe(&proto.layout, &cfg.layout) {
                        Ok(n) => n,
                        Err(why) => {
                            self.error(
                                "E0400",
                                format!(
                                    "controller {:?} port {}: {why}; the port is not output",
                                    c.name, pp.index
                                ),
                                ptarget,
                            );
                            continue;
                        }
                    };
                    let cap = ppu * bpp;
                    let start = match pp.addressing {
                        PortAddressing::Sequential => cursor_u,
                        PortAddressing::Absolute {
                            universe,
                            start_channel,
                        } => {
                            if start_channel == 0 || start_channel > 512 {
                                self.error(
                                    "E0400",
                                    format!(
                                        "controller {:?} port {}: start channel {start_channel} is outside 1..=512; the port is not output",
                                        c.name, pp.index
                                    ),
                                    ptarget,
                                );
                                continue;
                            }
                            (u32::from(universe), u32::from(start_channel) - 1)
                        }
                        PortAddressing::PortNative => {
                            if cursor_u.1 == 0 {
                                cursor_u
                            } else {
                                (cursor_u.0 + 1, 0)
                            }
                        }
                    };
                    let (mut u, mut ch) = start;
                    let mut intervals: Vec<(u32, u32, u32)> = Vec::new();
                    'segs: for seg in &pp.segments {
                        let n = seg.nodes();
                        let mut done = 0;
                        while done < n {
                            let room = cap.saturating_sub(ch) / bpp;
                            if room == 0 {
                                u += 1;
                                ch = 0;
                                continue;
                            }
                            if u < first || u > last {
                                let (code, what) = if artnet {
                                    ("E0402", "Art-Net port-address 0..=32767")
                                } else {
                                    ("E0403", "sACN universes 1..=63999")
                                };
                                self.error(
                                    code,
                                    format!(
                                        "controller {:?} port {}: universe {u} is outside {what}; the port is not output",
                                        c.name, pp.index
                                    ),
                                    ptarget.clone(),
                                );
                                ok = false;
                                break 'segs;
                            }
                            let take = room.min(n - done);
                            let end = ch + take * bpp;
                            match intervals.last_mut() {
                                Some((lu, _, b)) if *lu == u && *b == ch => *b = end,
                                _ => intervals.push((u, ch, end)),
                            }
                            if let PatchSegment::Pixels { .. } = seg {
                                match make_piece(seg, done, take, u, ch) {
                                    Some(p) => local_pieces.push(p),
                                    None => ok = false,
                                }
                            }
                            ch = end;
                            done += take;
                        }
                    }
                    if !ok {
                        continue;
                    }
                    if let Some(&(u, _, _)) =
                        intervals.iter().find(|(u, a, b)| uses.overlaps(*u, *a, *b))
                    {
                        self.error(
                            "E0401",
                            format!(
                                "controller {:?} port {}: channels in universe {u} overlap an earlier port; the port is not output",
                                c.name, pp.index
                            ),
                            ptarget,
                        );
                        continue;
                    }
                    for (u, a, b) in intervals {
                        uses.used.entry(u).or_default().push((a, b));
                    }
                    if (u, ch) > cursor_u {
                        cursor_u = (u, ch);
                    }
                    PortOrigin::Universe {
                        universe: start.0,
                        ch: start.1,
                        cap,
                    }
                }
                Space::Bytes => {
                    if matches!(pp.addressing, PortAddressing::Absolute { .. }) {
                        self.warn(
                            "W0425",
                            format!(
                                "controller {:?} port {}: absolute universe addressing has no meaning for DDP; the port continues the byte stream",
                                c.name, pp.index
                            ),
                            ptarget.clone(),
                        );
                    }
                    let start = cursor_b;
                    let mut b = cursor_b;
                    for seg in &pp.segments {
                        let n = seg.nodes();
                        if let PatchSegment::Pixels { .. } = seg {
                            let off = u32::try_from(b).unwrap_or(u32::MAX);
                            match make_piece(seg, 0, n, 0, off) {
                                Some(p) => local_pieces.push(p),
                                None => ok = false,
                            }
                        }
                        b += u64::from(n) * u64::from(bpp);
                    }
                    let (Ok(start32), Ok(_)) = (u32::try_from(start), u32::try_from(b)) else {
                        self.error(
                            "E0400",
                            format!(
                                "controller {:?} port {}: the DDP byte stream exceeds 4 GiB; the port is not output",
                                c.name, pp.index
                            ),
                            ptarget,
                        );
                        continue;
                    };
                    if !ok {
                        continue;
                    }
                    cursor_b = b;
                    bpp_lcm = lcm(bpp_lcm, bpp);
                    colour_counts.push(colour);
                    PortOrigin::Bytes { offset: start32 }
                }
            };
            if !ok {
                continue;
            }
            // Pixel bounds (the patch is compiled from the same table; checked defensively).
            let n_px = self.pixels.len;
            let in_bounds = |p: &Piece| {
                let last =
                    i64::from(p.pix_start) + i64::from(p.pix_step) * (i64::from(p.count) - 1);
                p.count > 0 && last >= 0 && last < i64::from(n_px) && p.pix_start < n_px
            };
            if let Some(bad) = local_pieces.iter().find(|p| !in_bounds(p)) {
                let first = bad.pix_start;
                self.error(
                    "E0405",
                    format!(
                        "controller {:?} port {}: patch refers to pixel {first} outside the PixelTable ({n_px}); the port is not output",
                        c.name, pp.index
                    ),
                    ptarget,
                );
                continue;
            }
            // Refresh limit (04 §15.4, W0420).
            let port_hz = cfg.ic.max_hz(pp.wire_nodes);
            max_hz = max_hz.min(port_hz);
            if port_hz.is_finite() && rate_hz > port_hz {
                self.warn(
                    "W0420",
                    format!(
                        "controller {:?} port {}: {} {} pixels refresh at most {port_hz:.1} Hz, below the send rate {rate_hz:.1} Hz",
                        c.name,
                        pp.index,
                        pp.wire_nodes,
                        cfg.ic.name
                    ),
                    ptarget,
                );
            }
            port_plans.push(PortPlan {
                index: pp.index,
                bytes_per_px: cfg.layout.bytes_per_px,
                order: order_letters(&cfg.layout.emitters),
                origin,
            });
            pieces.extend(local_pieces);
        }

        // Payload regions and packets.
        let mut packets: Vec<PacketPlan> = Vec::new();
        let mut region_of: BTreeMap<u32, u32> = BTreeMap::new();
        let payload_len: u32 = match proto.space {
            Space::Universes { artnet, .. } => {
                let mut off = 0u32;
                for (i, (u, iv)) in uses.used.iter().enumerate() {
                    let used = iv.iter().map(|&(_, b)| b).max().unwrap_or(0);
                    let mut len = if proto.layout.always_full_universe {
                        512
                    } else {
                        used
                    };
                    if artnet {
                        len = len.max(artnet::DMX_MIN_DATA as u32);
                        len += len % 2;
                    } else {
                        len = len.max(1);
                    }
                    region_of.insert(*u, off);
                    packets.push(PacketPlan {
                        hdr: 0..0,
                        payload: off..off + len,
                        seq_slot: u16::try_from(i).unwrap_or(u16::MAX),
                        // Validated to 0..=63999 above.
                        universe: u16::try_from(*u).unwrap_or(u16::MAX),
                        flags: 0,
                    });
                    off += len;
                }
                if let Some(p) = packets.last_mut() {
                    p.flags |= packet_flags::LAST_OF_FRAME;
                }
                off
            }
            Space::Bytes => {
                let total = u32::try_from(cursor_b).unwrap_or(u32::MAX);
                if let EncoderKind::Ddp(d) = &mut proto.enc {
                    d.data_type = match proto.ddp_type {
                        DdpTypeSel::Legacy0x01 => ddp::DATA_TYPE_LEGACY_RGB,
                        DdpTypeSel::Explicit(t) => t,
                        DdpTypeSel::Auto => {
                            let ty = match colour_counts.first() {
                                Some(&n) if colour_counts.iter().all(|&m| m == n) => match n {
                                    3 => ddp::PixelType::Rgb,
                                    4 => ddp::PixelType::Rgbw,
                                    _ => ddp::PixelType::Undefined,
                                },
                                _ => ddp::PixelType::Undefined,
                            };
                            ddp::data_type(ty, 8).unwrap_or(ddp::DATA_TYPE_LEGACY_RGB)
                        }
                    };
                    let unit = u16::try_from(bpp_lcm).unwrap_or(u16::MAX);
                    let chunk = u32::from(ddp::chunk_len(d.max_payload, unit)).max(1);
                    let mut off = 0u32;
                    while off < total {
                        let end = off.saturating_add(chunk).min(total);
                        packets.push(PacketPlan {
                            hdr: 0..0,
                            payload: off..end,
                            seq_slot: 0,
                            universe: 0,
                            flags: if end == total {
                                packet_flags::LAST_OF_FRAME
                            } else {
                                0
                            },
                        });
                        off = end;
                    }
                }
                total
            }
        };
        if packets.is_empty() {
            self.diags.push(
                Diagnostic::info(
                    "I0442",
                    format!("controller {:?} has nothing patched to send", c.name),
                )
                .with_target(target),
            );
            return None;
        }

        // Header templates.
        let hl = proto.enc.header_len();
        let mut headers = vec![0u8; hl * packets.len()];
        for (i, pkt) in packets.iter_mut().enumerate() {
            let range = i * hl..(i + 1) * hl;
            pkt.hdr = u32::try_from(range.start).unwrap_or(u32::MAX)
                ..u32::try_from(range.end).unwrap_or(u32::MAX);
            let len = u16::try_from(pkt.payload.end - pkt.payload.start).unwrap_or(u16::MAX);
            if let Err(e) = proto
                .enc
                .write_header_template(pkt, len, &mut headers[range])
            {
                self.error(
                    "E0400",
                    format!(
                        "controller {:?}: packet header cannot be built: {e}; not output",
                        c.name
                    ),
                    target,
                );
                return None;
            }
        }

        // Destinations.
        let port = port_override.unwrap_or_else(|| proto.enc.default_port());
        let (dest, packet_dests) = if proto.multicast {
            let dests: Box<[SocketAddr]> = packets
                .iter()
                .map(|p| SocketAddr::new(IpAddr::V4(sacn::multicast_addr(p.universe)), port))
                .collect();
            (
                dests.first().copied().unwrap_or(SocketAddr::new(ip, port)),
                dests,
            )
        } else {
            (self.dest(c, &proto, ip, port, local), Box::default())
        };
        let sync_template = proto.enc.sync_template();
        let sync_dest = sync_template.as_ref().map(|_| match &proto.enc {
            EncoderKind::Sacn(s) if proto.multicast => {
                SocketAddr::new(IpAddr::V4(sacn::multicast_addr(s.sync_universe)), port)
            }
            _ => dest,
        });

        // Segments relative to the device region (placed by the assembler).
        let mut segments = Vec::with_capacity(pieces.len());
        for p in &pieces {
            let region = region_of.get(&p.universe).copied().unwrap_or(0);
            segments.push(Segment {
                pix_start: p.pix_start,
                pix_step: p.pix_step,
                count: p.count,
                dst: region + p.off,
                dst_stride: p.stride,
                layout: p.layout,
                color: p.color,
                bright: p.bright,
                device: 0,
            });
        }

        // Stats.
        let mut stats = PlanStats::default();
        if matches!(proto.space, Space::Universes { .. }) {
            stats.universes = u32::try_from(packets.len()).unwrap_or(u32::MAX);
        }
        let sync_len = sync_template.as_ref().map_or(0, |t| t.len());
        let n_packets = packets.len() + usize::from(sync_template.is_some());
        stats.packets_per_frame = u32::try_from(n_packets).unwrap_or(u32::MAX);
        stats.bytes_per_frame =
            payload_len + u32::try_from(headers.len() + sync_len).unwrap_or(u32::MAX);

        let mut key = fnv1a(&pc.id.to_u128().to_le_bytes(), 0xcbf2_9ce4_8422_2325);
        key = fnv1a(proto.enc.name().as_bytes(), key);
        let mut dest_text = String::new();
        let _ = write!(dest_text, "{dest}");
        key = fnv1a(dest_text.as_bytes(), key);

        let seq_slots = packets
            .iter()
            .map(|p| p.seq_slot)
            .max()
            .map_or(1, |m| m.saturating_add(1));
        let plan = DevicePlan {
            id: c.id,
            name: c.name.clone(),
            key,
            protocol: proto.enc,
            dest,
            packet_dests,
            local,
            timing,
            pacing,
            payload: 0..payload_len,
            packets: packets.into(),
            seq_slots,
            header_templates: headers.into(),
            black: vec![0u8; payload_len as usize].into(),
            sync_template,
            sync_dest,
            max_hz,
            ports: port_plans.into(),
        };
        Some(DeviceUnit {
            plan,
            programs: std::mem::take(&mut self.programs),
            layouts: std::mem::take(&mut self.layouts),
            brightness: std::mem::take(&mut self.brightness),
            segments,
            stats,
        })
    }
}

/// Fills the protocol side of a stage `layout_json` (03 §19.2): for every wire of a device in
/// `plan`, sets `protocol`, `order`, `bytes_per_px` and the [`WireAddress`] of its first node,
/// splitting universe-space wires at universe boundaries so that each wire's pixels are
/// contiguous in one universe (receivers need no packing knowledge). Wires of controllers that
/// are not in the plan (virtual, dropped) stay [`WireAddress::Unresolved`].
pub fn resolve_layout(plan: &OutputPlan, layout: &mut LayoutJson) {
    let wires = std::mem::take(&mut layout.wires);
    let mut out = Vec::with_capacity(wires.len());
    for w in wires {
        let Some(dev) = plan.devices.iter().find(|d| d.id == w.controller) else {
            out.push(w);
            continue;
        };
        let Some(port) = dev.ports.iter().find(|p| p.index == w.port) else {
            out.push(w);
            continue;
        };
        let bpp = u32::from(port.bytes_per_px);
        let base = LayoutWire {
            protocol: dev.protocol.name().to_owned(),
            order: port.order.clone(),
            bytes_per_px: port.bytes_per_px,
            ..w.clone()
        };
        match port.origin {
            PortOrigin::Bytes { .. } => {
                let address = match port.origin.node_address(w.node_offset, bpp) {
                    Some(NodeAddress::Bytes(offset)) => WireAddress::Bytes { offset },
                    _ => WireAddress::Unresolved,
                };
                out.push(LayoutWire { address, ..base });
            }
            PortOrigin::Universe { .. } => {
                let mut k = 0u32;
                while k < w.count {
                    let Some(NodeAddress::Universe { universe, ch }) =
                        port.origin.node_address(w.node_offset + k, bpp)
                    else {
                        out.push(LayoutWire {
                            address: WireAddress::Unresolved,
                            ..base
                        });
                        break;
                    };
                    // Pixels left in this universe from `ch`.
                    let cap = match port.origin {
                        PortOrigin::Universe { cap, .. } => cap,
                        PortOrigin::Bytes { .. } => 0,
                    };
                    let room = (cap.saturating_sub(ch) / bpp.max(1)).max(1);
                    let n = room.min(w.count - k);
                    let first = i64::from(w.pixel_first) + i64::from(w.step) * i64::from(k);
                    out.push(LayoutWire {
                        node_offset: w.node_offset + k,
                        pixel_first: u32::try_from(first).unwrap_or(0),
                        count: n,
                        address: WireAddress::Universe {
                            universe: u16::try_from(universe).unwrap_or(u16::MAX),
                            channel: u16::try_from(ch + 1).unwrap_or(u16::MAX),
                        },
                        ..base.clone()
                    });
                    k += n;
                }
            }
        }
    }
    layout.wires = out;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn universe_origin_never_splits_pixels() {
        // RGB, 170 px per universe, starting at byte 3 of universe 1.
        let o = PortOrigin::Universe {
            universe: 1,
            ch: 3,
            cap: 510,
        };
        assert_eq!(
            o.node_address(0, 3),
            Some(NodeAddress::Universe { universe: 1, ch: 3 })
        );
        assert_eq!(
            o.node_address(168, 3),
            Some(NodeAddress::Universe {
                universe: 1,
                ch: 507
            })
        );
        assert_eq!(
            o.node_address(169, 3),
            Some(NodeAddress::Universe { universe: 2, ch: 0 })
        );
        assert_eq!(
            o.node_address(169 + 170, 3),
            Some(NodeAddress::Universe { universe: 3, ch: 0 })
        );
        assert_eq!(o.node_address(0, 0), None);
    }

    #[test]
    fn byte_origin_is_linear() {
        let o = PortOrigin::Bytes { offset: 12 };
        assert_eq!(o.node_address(5, 4), Some(NodeAddress::Bytes(32)));
        assert_eq!(o.node_address(u32::MAX, 4), None);
    }

    #[test]
    fn order_letters_are_one_char_per_channel() {
        assert_eq!(
            order_letters(&[Emitter::G, Emitter::R, Emitter::B, Emitter::W]),
            "GRBW"
        );
        assert_eq!(order_letters(&[Emitter::Fixed(0), Emitter::Ww]), "XY");
    }
}
