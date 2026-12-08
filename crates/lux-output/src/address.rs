//! Address tables (09 C.2/C.3, R18): which universe/channel every pixel lands on, and which
//! pixel a universe/channel drives. Built lazily from a compiled [`OutputPlan`] + PatchTable and
//! cached per plan epoch (Control thread; never on Render/Output).
//!
//! Data flow: `OutputPlan` (engine `CompiledShow.output`) → [`AddressMap::build`] on the
//! Control thread at the first R18 request after a swap → `patch.lookup` / `patch.find` /
//! `patch.summary` (lux-api `patch.rs`) → Studio patch views (M1c). The map is dropped when the
//! plan epoch changes.
//!
//! The map is derived from the plan's resolved placement ([`PortPlan::node_address`], which
//! follows pins and split pixels) and its run status: a run the plan does not output (S0806
//! overlap) has no addresses. Byte-stream protocols (DDP) carry byte offsets instead of
//! universe/channel (`PixelAddr::byte`, [`AddressMap::find_byte`]).
//!
//! Invariants (proptested): `find(lookup(p)) == p` for every patched pixel part; spans of one
//! `(controller, universe)` never overlap; each pixel occupies exactly its bytes-per-pixel
//! channels.
//!
//! Memory: one [`PixelAddr`] per table pixel (≈ 40 B) plus one [`Span`] per contiguous run of
//! pixels per universe.
//!
//! **Owner:** patch agent (M1e).

use std::collections::HashMap;

use lux_core::id::ControllerId;
use lux_stage::{PatchPort, PatchSegment, PatchTable};
use serde::{Deserialize, Serialize};
use smallvec::SmallVec;

use crate::plan::{DevicePlan, NodeAddress, OutputPlan, PortOrigin, PortPlan, RunStatus};

/// One contiguous part of a pixel on the wire (a split pixel has two).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AddrPart {
    /// Universe (protocol numbering).
    pub universe: u16,
    /// 1-based first channel.
    pub channel: u16,
    /// Channels in this part.
    pub len: u8,
    /// Index into the wire colour order of the part's first channel (0 for the first part).
    pub component0: u8,
}

/// Where a table pixel lands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PixelAddr {
    /// Controller.
    pub controller: ControllerId,
    /// Physical port.
    pub port: u16,
    /// Node index on the port (after nulls and gaps).
    pub node: u32,
    /// Parts (1, or 2 when split across universes); empty for byte-stream protocols.
    pub parts: SmallVec<[AddrPart; 2]>,
    /// Byte offset of the pixel in the device stream (DDP), else `None`.
    pub byte: Option<u32>,
    /// Bytes per pixel on the wire.
    pub bytes_per_px: u8,
    /// Wire colour order letters (`"GRB"`).
    pub order: String,
}

/// A channel span of a universe: consecutive channels carrying consecutive pixels.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    /// 1-based first channel.
    pub channel: u16,
    /// Channels.
    pub len: u16,
    /// Pixel of the first channel.
    pub first_pixel: u32,
    /// Pixel step between consecutive pixels (+1 / −1).
    pub step: i8,
    /// Bytes per pixel.
    pub stride: u8,
    /// Bytes of `first_pixel` that lie before this span (split pixel continued from the
    /// previous universe); 0 otherwise.
    pub skip: u8,
    /// Port.
    pub port: u16,
}

impl Span {
    /// Pixel and colour component at 1-based `channel` (must be inside the span).
    #[must_use]
    pub fn at(&self, channel: u16) -> Option<(u32, u8)> {
        if channel < self.channel || channel >= self.channel.saturating_add(self.len) {
            return None;
        }
        let off = u32::from(self.skip) + u32::from(channel - self.channel);
        let stride = u32::from(self.stride.max(1));
        let k = i64::from(off / stride);
        let px = i64::from(self.first_pixel) + i64::from(self.step) * k;
        Some((
            u32::try_from(px).ok()?,
            u8::try_from(off % stride).unwrap_or(0),
        ))
    }

    fn bytes(&self) -> u32 {
        u32::from(self.skip) + u32::from(self.len)
    }
}

/// Spans of one universe of one controller, sorted by channel, non-overlapping.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UniverseSpans {
    /// Controller.
    pub controller: ControllerId,
    /// Universe.
    pub universe: u16,
    /// Spans.
    pub spans: Vec<Span>,
}

/// A byte span of a device stream (DDP).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ByteSpan {
    /// First byte.
    pub byte: u32,
    /// Bytes.
    pub len: u32,
    /// Pixel of the first byte.
    pub first_pixel: u32,
    /// Pixel step (+1 / −1).
    pub step: i8,
    /// Bytes per pixel.
    pub stride: u8,
    /// Port.
    pub port: u16,
}

/// Byte spans of one byte-stream controller, sorted by byte.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamSpans {
    /// Controller.
    pub controller: ControllerId,
    /// Spans.
    pub spans: Vec<ByteSpan>,
}

/// Occupancy of one port (`patch.summary`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortSummary {
    /// Port.
    pub port: u16,
    /// Patched (output) pixels.
    pub pixels: u32,
    /// Address of the first output pixel.
    pub first: Option<AddrPart>,
    /// Address of the last output pixel's last part.
    pub last: Option<AddrPart>,
}

/// Channels used in one universe (`patch.summary`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UniverseUse {
    /// Universe.
    pub universe: u16,
    /// Channels carrying pixel data.
    pub channels: u16,
}

/// Per-controller summary row (`patch.summary`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerSummary {
    /// Controller.
    pub controller: ControllerId,
    /// First and last universe used (`None` for byte streams or nothing output).
    pub universes: Option<(u16, u16)>,
    /// Patched pixel occurrences.
    pub pixels: u32,
    /// Channels (bytes) carrying pixel data.
    pub channels: u32,
    /// Per port, in port order.
    pub ports: Vec<PortSummary>,
    /// Per universe, ascending.
    pub universe_use: Vec<UniverseUse>,
}

/// Result of [`AddressMap::find`] with the colour component.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    /// Table pixel.
    pub pixel: u32,
    /// Index into the wire colour order.
    pub component: u8,
    /// Port.
    pub port: u16,
}

/// The address map of one plan epoch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AddressMap {
    /// Plan epoch the map was built for.
    pub epoch: u64,
    /// Index = table pixel; `None` = unpatched. A pixel patched more than once (mirror runs)
    /// keeps its first address in plan order.
    pub by_pixel: Vec<Option<PixelAddr>>,
    /// Sorted by `(device order, universe)`.
    pub by_universe: Vec<UniverseSpans>,
    /// Byte-stream controllers, in device order.
    pub by_stream: Vec<StreamSpans>,
    /// Summary rows in device order.
    summaries: Vec<ControllerSummary>,
}

/// Builder state per device.
struct DevAcc {
    universes: Vec<(u16, Vec<Span>)>,
    stream: Vec<ByteSpan>,
    summary: ControllerSummary,
}

impl DevAcc {
    fn spans(&mut self, universe: u16) -> &mut Vec<Span> {
        let i = match self.universes.iter().position(|(u, _)| *u == universe) {
            Some(i) => i,
            None => {
                self.universes.push((universe, Vec::new()));
                self.universes.len() - 1
            }
        };
        &mut self.universes[i].1
    }
}

/// Appends a pixel part to `spans`, extending the last span when the part continues it
/// (contiguous channels, the next pixel in a ±1 direction, the last pixel complete).
fn push_span(spans: &mut Vec<Span>, part: Span) {
    if let Some(last) = spans.last_mut() {
        let stride = u32::from(last.stride.max(1));
        let end = u32::from(last.channel) + u32::from(last.len);
        if part.skip == 0
            && last.bytes() % stride == 0
            && last.port == part.port
            && last.stride == part.stride
            && end == u32::from(part.channel)
        {
            // Pixel slots in the span so far (a leading partial pixel counts as one).
            let k = i64::from(last.bytes() / stride);
            let dir = if k == 1 {
                i64::from(part.first_pixel) - i64::from(last.first_pixel)
            } else {
                i64::from(last.step)
            };
            if (dir == 1 || dir == -1)
                && i64::from(last.first_pixel) + dir * k == i64::from(part.first_pixel)
                && let Some(len) = last.len.checked_add(part.len)
            {
                last.len = len;
                last.step = if dir > 0 { 1 } else { -1 };
                return;
            }
        }
    }
    spans.push(part);
}

fn push_byte_span(spans: &mut Vec<ByteSpan>, part: ByteSpan) {
    if let Some(last) = spans.last_mut()
        && last.port == part.port
        && last.stride == part.stride
        && last.byte.checked_add(last.len) == Some(part.byte)
    {
        let k = i64::from(last.len / u32::from(last.stride.max(1)));
        let dir = if k == 1 {
            i64::from(part.first_pixel) - i64::from(last.first_pixel)
        } else {
            i64::from(last.step)
        };
        if (dir == 1 || dir == -1)
            && i64::from(last.first_pixel) + dir * k == i64::from(part.first_pixel)
        {
            last.len += part.len;
            last.step = if dir > 0 { 1 } else { -1 };
            return;
        }
    }
    spans.push(part);
}

/// Universe-space parts of node `n` of `port`.
fn universe_parts(port: &PortPlan, n: u32) -> Option<SmallVec<[AddrPart; 2]>> {
    let bpp = u32::from(port.bytes_per_px);
    let Some(NodeAddress::Universe { universe, ch }) = port.node_address(n) else {
        return None;
    };
    let k = port.addr.partition_point(|a| a.node <= n);
    let (cap, split) = match port.addr.get(k.checked_sub(1)?)?.origin {
        PortOrigin::Universe { cap, split, .. } => (cap, split),
        PortOrigin::Bytes { .. } => return None,
    };
    let mut parts = SmallVec::new();
    let mut u = universe;
    let mut c = ch;
    let mut left = bpp;
    let mut comp = 0u32;
    while left > 0 {
        let room = if split { cap.saturating_sub(c) } else { left };
        if room == 0 {
            u = u.checked_add(1)?;
            c = 0;
            continue;
        }
        let take = room.min(left);
        parts.push(AddrPart {
            universe: u16::try_from(u).ok()?,
            channel: u16::try_from(c + 1).ok()?,
            len: u8::try_from(take).ok()?,
            component0: u8::try_from(comp).ok()?,
        });
        left -= take;
        comp += take;
        c += take;
    }
    Some(parts)
}

/// Output status of wire node `n` of a port: true if the node belongs to an output run.
fn node_is_output(dev: &DevicePlan, port: u16, n: u32) -> bool {
    dev.runs
        .iter()
        .filter(|r| r.port == port)
        .find(|r| n >= r.node && n < r.node.saturating_add(r.nodes))
        .is_none_or(|r| r.status == RunStatus::Output)
}

/// Every `(node, pixel)` of a patch port, in wire order.
fn port_pixels(pp: &PatchPort) -> impl Iterator<Item = (u32, u32)> + '_ {
    let mut node = 0u32;
    pp.segments.iter().flat_map(move |seg| {
        let base = node;
        node = node.saturating_add(seg.nodes());
        let n = match seg {
            PatchSegment::Pixels { len, .. } => *len,
            _ => 0,
        };
        (0..n).filter_map(move |k| Some((base + k, seg.pixel_at(k)?)))
    })
}

impl AddressMap {
    /// Builds the map for `plan` and the patch it was compiled from; `pixels` is the
    /// PixelTable length.
    #[must_use]
    pub fn build(plan: &OutputPlan, patch: &PatchTable, pixels: u32) -> Self {
        let mut by_pixel: Vec<Option<PixelAddr>> = vec![None; pixels as usize];
        let mut by_universe = Vec::new();
        let mut by_stream = Vec::new();
        let mut summaries = Vec::new();
        for dev in plan.devices.iter() {
            let Some(pc) = patch.controller(dev.id) else {
                continue;
            };
            let mut acc = DevAcc {
                universes: Vec::new(),
                stream: Vec::new(),
                summary: ControllerSummary {
                    controller: dev.id,
                    universes: None,
                    pixels: 0,
                    channels: 0,
                    ports: Vec::new(),
                    universe_use: Vec::new(),
                },
            };
            for port in &dev.ports {
                let Some(pp) = pc.ports.iter().find(|p| p.index == port.index) else {
                    continue;
                };
                let mut ps = PortSummary {
                    port: port.index,
                    pixels: 0,
                    first: None,
                    last: None,
                };
                let stride = port.bytes_per_px;
                for (node, px) in port_pixels(pp) {
                    if !node_is_output(dev, port.index, node) {
                        continue;
                    }
                    let (parts, byte) = match port.node_address(node) {
                        Some(NodeAddress::Bytes(b)) => (SmallVec::new(), Some(b)),
                        Some(NodeAddress::Universe { .. }) => match universe_parts(port, node) {
                            Some(p) => (p, None),
                            None => continue,
                        },
                        None => continue,
                    };
                    for p in &parts {
                        push_span(
                            acc.spans(p.universe),
                            Span {
                                channel: p.channel,
                                len: u16::from(p.len),
                                first_pixel: px,
                                step: 1,
                                stride,
                                skip: p.component0,
                                port: port.index,
                            },
                        );
                    }
                    if let Some(b) = byte {
                        push_byte_span(
                            &mut acc.stream,
                            ByteSpan {
                                byte: b,
                                len: u32::from(stride),
                                first_pixel: px,
                                step: 1,
                                stride,
                                port: port.index,
                            },
                        );
                    }
                    ps.pixels += 1;
                    if ps.first.is_none() {
                        ps.first = parts.first().copied();
                    }
                    if let Some(l) = parts.last() {
                        ps.last = Some(*l);
                    }
                    if let Some(slot) = by_pixel.get_mut(px as usize)
                        && slot.is_none()
                    {
                        *slot = Some(PixelAddr {
                            controller: dev.id,
                            port: port.index,
                            node,
                            parts,
                            byte,
                            bytes_per_px: stride,
                            order: port.order.clone(),
                        });
                    }
                }
                acc.summary.pixels += ps.pixels;
                acc.summary.channels += ps.pixels * u32::from(stride);
                acc.summary.ports.push(ps);
            }
            acc.universes.sort_by_key(|(u, _)| *u);
            for (u, spans) in &mut acc.universes {
                spans.sort_by_key(|s| s.channel);
                let used: u32 = spans.iter().map(|s| u32::from(s.len)).sum();
                acc.summary.universe_use.push(UniverseUse {
                    universe: *u,
                    channels: u16::try_from(used).unwrap_or(u16::MAX),
                });
            }
            acc.summary.universes = match (acc.universes.first(), acc.universes.last()) {
                (Some((a, _)), Some((b, _))) => Some((*a, *b)),
                _ => None,
            };
            for (universe, spans) in acc.universes {
                by_universe.push(UniverseSpans {
                    controller: dev.id,
                    universe,
                    spans,
                });
            }
            if !acc.stream.is_empty() {
                acc.stream.sort_by_key(|s| s.byte);
                by_stream.push(StreamSpans {
                    controller: dev.id,
                    spans: acc.stream,
                });
            }
            summaries.push(acc.summary);
        }
        Self {
            epoch: plan.epoch.0,
            by_pixel,
            by_universe,
            by_stream,
            summaries,
        }
    }

    /// `patch.lookup`: address of a pixel.
    #[must_use]
    pub fn lookup(&self, pixel: u32) -> Option<&PixelAddr> {
        self.by_pixel.get(pixel as usize).and_then(Option::as_ref)
    }

    /// `patch.find`: pixel driven by `(controller, universe, 1-based channel)`.
    #[must_use]
    pub fn find(&self, controller: ControllerId, universe: u16, channel: u16) -> Option<u32> {
        self.find_component(controller, universe, channel)
            .map(|f| f.pixel)
    }

    /// `patch.find` with the colour component and port.
    #[must_use]
    pub fn find_component(
        &self,
        controller: ControllerId,
        universe: u16,
        channel: u16,
    ) -> Option<Found> {
        let us = self
            .by_universe
            .iter()
            .find(|u| u.controller == controller && u.universe == universe)?;
        let k = us.spans.partition_point(|s| s.channel <= channel);
        let span = us.spans.get(k.checked_sub(1)?)?;
        let (pixel, component) = span.at(channel)?;
        Some(Found {
            pixel,
            component,
            port: span.port,
        })
    }

    /// `patch.find` for byte-stream controllers: pixel at stream byte `byte`.
    #[must_use]
    pub fn find_byte(&self, controller: ControllerId, byte: u32) -> Option<Found> {
        let ss = self.by_stream.iter().find(|s| s.controller == controller)?;
        let k = ss.spans.partition_point(|s| s.byte <= byte);
        let s = ss.spans.get(k.checked_sub(1)?)?;
        let off = byte.checked_sub(s.byte)?;
        if off >= s.len {
            return None;
        }
        let stride = u32::from(s.stride.max(1));
        let px = i64::from(s.first_pixel) + i64::from(s.step) * i64::from(off / stride);
        Some(Found {
            pixel: u32::try_from(px).ok()?,
            component: u8::try_from(off % stride).unwrap_or(0),
            port: s.port,
        })
    }

    /// `patch.summary`: one row per output controller, in device order.
    #[must_use]
    pub fn summary(&self) -> Vec<ControllerSummary> {
        self.summaries.clone()
    }

    /// `patch.summary { controller }`.
    #[must_use]
    pub fn summary_of(&self, controller: ControllerId) -> Option<&ControllerSummary> {
        self.summaries.iter().find(|s| s.controller == controller)
    }
}

/// [`AddressMap`] as the address source of `lux_stage::points::csv_points` (03 §20): each
/// patched pixel gives its controller name, port and first universe part, or for byte-stream
/// controllers (DDP) the 1-based stream byte with no universe.
#[derive(Clone, Copy, Debug)]
pub struct CsvAddresses<'a> {
    map: &'a AddressMap,
    stage: &'a lux_model::doc::stage::Stage,
}

impl<'a> CsvAddresses<'a> {
    /// Addresses of `map`, controller names from `stage`.
    #[must_use]
    pub const fn new(map: &'a AddressMap, stage: &'a lux_model::doc::stage::Stage) -> Self {
        Self { map, stage }
    }
}

impl lux_stage::points::PixelAddressSource for CsvAddresses<'_> {
    fn address(&self, px: u32) -> Option<lux_stage::points::PixelAddress> {
        let a = self.map.lookup(px)?;
        let (universe, channel) = match (a.parts.first(), a.byte) {
            (Some(part), _) => (Some(part.universe), u32::from(part.channel)),
            (None, Some(byte)) => (None, byte.checked_add(1)?),
            (None, None) => return None,
        };
        let controller = self
            .stage
            .controllers
            .get(&a.controller)
            .map_or_else(|| a.controller.to_string(), |c| c.name.clone());
        Some(lux_stage::points::PixelAddress {
            controller,
            port: a.port,
            universe,
            channel,
        })
    }
}

/// Index of every pixel part by `(controller, universe, channel)`: test oracle helper.
#[doc(hidden)]
#[must_use]
pub fn channel_owners(map: &AddressMap) -> HashMap<(ControllerId, u16, u16), u32> {
    let mut out = HashMap::new();
    for us in &map.by_universe {
        for s in &us.spans {
            for c in s.channel..s.channel.saturating_add(s.len) {
                if let Some((p, _)) = s.at(c) {
                    out.insert((us.controller, us.universe, c), p);
                }
            }
        }
    }
    out
}
