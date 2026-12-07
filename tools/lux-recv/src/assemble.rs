//! Frame reassembly: maps decoded payloads to pixel colours using the layout's wires.
//!
//! The [`Assembler`] precomputes, for every wire in the `layout_json` export, where each pixel's
//! bytes live on the wire (universe + byte offset for Art-Net/sACN, device byte offset for DDP)
//! and which emitter each byte drives. Received packets are then a table lookup.
//!
//! # Frame boundaries
//!
//! A *device* is one controller of one protocol. A device completes a frame on:
//! * Art-Net: ArtSync (once any ArtSync has been seen, the receiver is in synchronous mode like
//!   an Art-Net node and completes only on ArtSync); otherwise when every universe of the device
//!   has arrived, or when a universe repeats before that.
//! * sACN: a sync packet for the synchronization address its data carries; otherwise as
//!   Art-Net without sync. Out-of-order packets are discarded (E1.31 §6.7.2); a stream with
//!   Stream_Terminated set is dropped from the expected set until it sends data again.
//! * DDP: the push flag; senders that never push complete when a packet reaches the end of the
//!   device's byte range.
//!
//! The assembler emits a frame when every active device has completed since the last frame, or
//! when one device completes a second time (another device is silent).
//!
//! # Universe packing assumption
//!
//! A universe-addressed wire starts at `(universe, channel)`. If its bytes run past channel 512,
//! the next pixel starts at channel 1 of the next universe (M0 packing: no pixel splitting, 170
//! RGB / 128 RGBW pixels per universe). Exporters that use other packings must emit one wire per
//! universe run, which the assembler handles exactly.

use std::collections::{HashMap, HashSet};
use std::fmt;

use lux_core::id::ControllerId;
use lux_output::decode::{Decoded, Protocol};
use lux_output::encode::sacn;
use lux_stage::LayoutJson;
use lux_stage::export::WireAddress;

/// Channels in one DMX universe.
const UNIVERSE_CHANNELS: usize = 512;

/// Emitter slot of a wire byte.
const SLOT_R: u8 = 0;
const SLOT_G: u8 = 1;
const SLOT_B: u8 = 2;
const SLOT_W: u8 = 3;

/// Layout problems that make reassembly impossible.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AssembleError {
    /// More than one DDP controller remains after filtering: DDP packets carry no controller
    /// identity, so their byte offsets would collide.
    #[error(
        "layout has {0} DDP controllers; select one with --controller (DDP packets do not \
         identify their controller)"
    )]
    AmbiguousDdp(usize),
    /// No wire matches the selected protocols / controller.
    #[error("no layout wires match the selected protocols and controller")]
    NoWires,
}

/// Which part of the layout to reassemble.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Only this controller (None = all).
    pub controller: Option<ControllerId>,
    /// Only these protocols (empty = all).
    pub protocols: Vec<Protocol>,
}

impl Filter {
    fn accepts(&self, controller: ControllerId, proto: Protocol) -> bool {
        self.controller.is_none_or(|c| c == controller)
            && (self.protocols.is_empty() || self.protocols.contains(&proto))
    }
}

/// A non-fatal layout problem (the affected wire is skipped).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutWarning {
    /// Index of the wire in `layout.wires`.
    pub wire: usize,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for LayoutWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "wire {}: {}", self.wire, self.message)
    }
}

/// One wire byte: which pixel and emitter it drives. 16-bit channels route only the MSB.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct ByteRoute {
    /// Byte offset within the universe data or the DDP device stream.
    offset: u32,
    pixel: u32,
    slot: u8,
}

/// Completion bookkeeping of one device.
#[derive(Debug)]
struct Device {
    protocol: Protocol,
    /// Universes the device's wires occupy (universe protocols).
    universes: HashSet<u16>,
    /// Universes received since the last device completion.
    seen: HashSet<u16>,
    /// Received any data since the last completion.
    dirty: bool,
    /// Completed since the last emitted frame.
    completed: bool,
    /// sACN synchronization address carried by the latest data (0 = none).
    sync_universe: u16,
    /// sACN stream terminated.
    terminated: bool,
    /// End of the DDP byte range.
    ddp_end: u32,
}

/// Accumulates packets into a per-pixel RGB(W) frame.
#[derive(Debug)]
pub struct Assembler {
    pixel_count: usize,
    /// Raw R, G, B, W per pixel as received.
    chan: Vec<[u8; 4]>,
    /// Display colours of the last completed frame (W folded into RGB).
    rgb: Vec<[u8; 3]>,
    /// (protocol, universe) → byte routes sorted by offset, and the devices using it.
    universes: HashMap<(Protocol, u16), (Vec<ByteRoute>, Vec<usize>)>,
    /// DDP routes sorted by offset, and the DDP device.
    ddp: Option<(Vec<ByteRoute>, usize)>,
    devices: Vec<Device>,
    /// Last sACN sequence per (cid, universe).
    sacn_seq: HashMap<([u8; 16], u16), u8>,
    artsync_mode: bool,
    ddp_push_seen: bool,
    frames: u64,
    warnings: Vec<LayoutWarning>,
}

fn protocol_of(name: &str) -> Option<Protocol> {
    match name.to_ascii_lowercase().as_str() {
        "artnet" | "art-net" => Some(Protocol::ArtNet),
        "sacn" | "e131" | "e1.31" => Some(Protocol::Sacn),
        "ddp" => Some(Protocol::Ddp),
        _ => None,
    }
}

/// Emitter slots of each byte of one pixel, from the wire order (`"GRB"`, `"GRBW"`, …) and
/// bytes per pixel. 16-bit layouts route the MSB of each channel and skip the LSB.
fn byte_slots(order: &str, bytes_per_px: u8) -> Result<Vec<Option<u8>>, String> {
    let channels = order.chars().count();
    let bpp = usize::from(bytes_per_px);
    if channels == 0 || bpp == 0 || bpp % channels != 0 {
        return Err(format!(
            "order {order:?} does not divide bytes_per_px {bytes_per_px}"
        ));
    }
    let width = bpp / channels;
    if width > 2 {
        return Err(format!("unsupported {width}-byte channels"));
    }
    let mut slots = Vec::with_capacity(bpp);
    for c in order.chars() {
        let slot = match c.to_ascii_uppercase() {
            'R' => Some(SLOT_R),
            'G' => Some(SLOT_G),
            'B' => Some(SLOT_B),
            'W' => Some(SLOT_W),
            _ => None, // amber, UV, … are not displayed
        };
        slots.push(slot);
        if width == 2 {
            slots.push(None);
        }
    }
    Ok(slots)
}

impl Assembler {
    /// Builds the routing tables for `layout`, keeping the wires `filter` accepts.
    ///
    /// # Errors
    /// [`AssembleError`] if nothing matches or DDP is ambiguous.
    pub fn new(layout: &LayoutJson, filter: &Filter) -> Result<Self, AssembleError> {
        let pixel_count = layout.pixel_count as usize;
        let mut warnings = Vec::new();
        let mut device_index: HashMap<(ControllerId, Protocol), usize> = HashMap::new();
        let mut devices: Vec<Device> = Vec::new();
        let mut universes: HashMap<(Protocol, u16), (Vec<ByteRoute>, Vec<usize>)> = HashMap::new();
        let mut ddp_routes: Vec<ByteRoute> = Vec::new();

        for (wi, wire) in layout.wires.iter().enumerate() {
            let mut warn = |message: String| {
                warnings.push(LayoutWarning { wire: wi, message });
            };
            let Some(proto) = protocol_of(&wire.protocol) else {
                warn(format!("unknown protocol {:?}", wire.protocol));
                continue;
            };
            if !filter.accepts(wire.controller, proto) {
                continue;
            }
            let slots = match byte_slots(&wire.order, wire.bytes_per_px) {
                Ok(s) => s,
                Err(e) => {
                    warn(e);
                    continue;
                }
            };
            let bpp = slots.len();
            let step = i64::from(wire.step.signum());
            if step == 0 && wire.count > 1 {
                warn("step 0".into());
                continue;
            }
            let pixel_at = |k: u32| i64::from(wire.pixel_first) + step * i64::from(k);
            let last = pixel_at(wire.count.saturating_sub(1));
            if wire.count > 0
                && (pixel_at(0) < 0
                    || last < 0
                    || pixel_at(0) >= pixel_count as i64
                    || last >= pixel_count as i64)
            {
                warn("pixel range outside pixel_count".into());
                continue;
            }
            let next = devices.len();
            let dev = *device_index.entry((wire.controller, proto)).or_insert(next);
            if dev == next {
                devices.push(Device {
                    protocol: proto,
                    universes: HashSet::new(),
                    seen: HashSet::new(),
                    dirty: false,
                    completed: false,
                    sync_universe: 0,
                    terminated: false,
                    ddp_end: 0,
                });
            }

            match (proto, &wire.address) {
                (
                    Protocol::ArtNet | Protocol::Sacn,
                    WireAddress::Universe { universe, channel },
                ) => {
                    if *channel == 0 || usize::from(*channel) > UNIVERSE_CHANNELS {
                        warn(format!("channel {channel} outside 1..=512"));
                        continue;
                    }
                    if bpp > UNIVERSE_CHANNELS {
                        warn("pixel larger than a universe".into());
                        continue;
                    }
                    let mut u = u32::from(*universe);
                    let mut ch = usize::from(*channel) - 1;
                    for k in 0..wire.count {
                        if ch + bpp > UNIVERSE_CHANNELS {
                            u += 1;
                            ch = 0;
                        }
                        let Ok(u16v) = u16::try_from(u) else {
                            warn("universe overflow".into());
                            break;
                        };
                        let pixel = pixel_at(k) as u32;
                        let entry = universes.entry((proto, u16v)).or_default();
                        for (i, slot) in slots.iter().enumerate() {
                            if let Some(slot) = *slot {
                                entry.0.push(ByteRoute {
                                    offset: (ch + i) as u32,
                                    pixel,
                                    slot,
                                });
                            }
                        }
                        if !entry.1.contains(&dev) {
                            entry.1.push(dev);
                        }
                        devices[dev].universes.insert(u16v);
                        ch += bpp;
                    }
                }
                (Protocol::Ddp, WireAddress::Bytes { offset }) => {
                    let mut off = u64::from(*offset);
                    for k in 0..wire.count {
                        let pixel = pixel_at(k) as u32;
                        for (i, slot) in slots.iter().enumerate() {
                            if let Some(slot) = *slot {
                                ddp_routes.push(ByteRoute {
                                    offset: (off + i as u64) as u32,
                                    pixel,
                                    slot,
                                });
                            }
                        }
                        off += bpp as u64;
                    }
                    let end = u32::try_from(off).unwrap_or(u32::MAX);
                    devices[dev].ddp_end = devices[dev].ddp_end.max(end);
                }
                (_, WireAddress::Unresolved) => warn("address unresolved".into()),
                _ => warn("address kind does not match protocol".into()),
            }
        }

        // Devices without any route (all their wires skipped) are not expected.
        let ddp_devices: Vec<usize> = (0..devices.len())
            .filter(|&d| devices[d].protocol == Protocol::Ddp && devices[d].ddp_end > 0)
            .collect();
        if ddp_devices.len() > 1 {
            return Err(AssembleError::AmbiguousDdp(ddp_devices.len()));
        }
        for (routes, _) in universes.values_mut() {
            routes.sort_by_key(|r| r.offset);
        }
        ddp_routes.sort_by_key(|r| r.offset);
        let ddp = ddp_devices.first().map(|&d| (ddp_routes, d));
        if universes.is_empty() && ddp.is_none() {
            return Err(AssembleError::NoWires);
        }
        Ok(Self {
            pixel_count,
            chan: vec![[0; 4]; pixel_count],
            rgb: vec![[0; 3]; pixel_count],
            universes,
            ddp,
            devices,
            sacn_seq: HashMap::new(),
            artsync_mode: false,
            ddp_push_seen: false,
            frames: 0,
            warnings,
        })
    }

    /// Layout problems found while building the routes.
    #[must_use]
    pub fn warnings(&self) -> &[LayoutWarning] {
        &self.warnings
    }

    /// Universes (sorted) the layout expects for `proto`; used for sACN multicast joins.
    #[must_use]
    pub fn universes(&self, proto: Protocol) -> Vec<u16> {
        let mut v: Vec<u16> = self
            .universes
            .keys()
            .filter(|(p, _)| *p == proto)
            .map(|&(_, u)| u)
            .collect();
        v.sort_unstable();
        v
    }

    /// Protocols with at least one routed wire.
    #[must_use]
    pub fn protocols(&self) -> Vec<Protocol> {
        let mut v: Vec<Protocol> = Vec::new();
        for d in &self.devices {
            if !v.contains(&d.protocol) {
                v.push(d.protocol);
            }
        }
        v
    }

    /// Frames emitted so far.
    #[must_use]
    pub fn frames(&self) -> u64 {
        self.frames
    }

    fn apply(chan: &mut [[u8; 4]], routes: &[ByteRoute], base: u32, data: &[u8]) {
        let end = u64::from(base) + data.len() as u64;
        let start = routes.partition_point(|r| r.offset < base);
        for r in &routes[start..] {
            if u64::from(r.offset) >= end {
                break;
            }
            let byte = data[(r.offset - base) as usize];
            if let Some(px) = chan.get_mut(r.pixel as usize) {
                px[usize::from(r.slot)] = byte;
            }
        }
    }

    /// New data for device `d` is about to be applied: if the device already completed a frame
    /// that has not been emitted yet (another device is slower or silent), that frame ends now.
    fn begin_data(&mut self, d: usize) -> bool {
        if self.devices[d].completed {
            self.emit();
            true
        } else {
            false
        }
    }

    /// Universe `u` is about to be applied for device `d`: a universe repeating before the
    /// device's set was complete ends the device's previous frame (non-sync devices).
    fn before_universe(&mut self, d: usize, u: u16, sync_driven: bool) -> bool {
        let mut emitted = false;
        if !sync_driven && self.devices[d].seen.contains(&u) {
            self.devices[d].seen.clear();
            emitted |= self.complete(d);
        }
        emitted | self.begin_data(d)
    }

    /// Universe `u` was applied for device `d`; completes the device once its full universe set
    /// arrived (non-sync devices).
    fn after_universe(&mut self, d: usize, u: u16, sync_driven: bool) -> bool {
        let dev = &mut self.devices[d];
        dev.dirty = true;
        dev.terminated = false;
        dev.seen.insert(u);
        if !sync_driven && dev.universes.iter().all(|x| dev.seen.contains(x)) {
            dev.seen.clear();
            return self.complete(d);
        }
        false
    }

    /// Device `d` completed a frame. Returns whether the assembler emitted a frame.
    fn complete(&mut self, d: usize) -> bool {
        let dev = &mut self.devices[d];
        dev.completed = true;
        dev.dirty = false;
        self.emit_if_all()
    }

    /// Emits a frame if every active device has completed (and at least one has).
    fn emit_if_all(&mut self) -> bool {
        let mut active = self
            .devices
            .iter()
            .filter(|x| !x.terminated && (x.protocol != Protocol::Ddp || x.ddp_end > 0));
        let all = active.clone().all(|x| x.completed);
        if all && active.any(|x| x.completed) {
            self.emit();
            true
        } else {
            false
        }
    }

    fn emit(&mut self) {
        for (dst, c) in self.rgb.iter_mut().zip(&self.chan) {
            let w = c[3];
            *dst = [
                c[0].saturating_add(w),
                c[1].saturating_add(w),
                c[2].saturating_add(w),
            ];
        }
        for dev in &mut self.devices {
            dev.completed = false;
        }
        self.frames += 1;
    }

    /// Feeds one decoded packet; returns true when a frame completed (read it with
    /// [`Self::pixels`]).
    pub fn feed(&mut self, packet: &Decoded<'_>) -> bool {
        match *packet {
            Decoded::ArtDmx { universe, data, .. } => {
                let Some((_, devs)) = self.universes.get(&(Protocol::ArtNet, universe)) else {
                    return false;
                };
                let devs = devs.clone();
                let sync = self.artsync_mode;
                let mut emitted = false;
                for &d in &devs {
                    emitted |= self.before_universe(d, universe, sync);
                }
                if let Some((routes, _)) = self.universes.get(&(Protocol::ArtNet, universe)) {
                    Self::apply(&mut self.chan, routes, 0, data);
                }
                for d in devs {
                    emitted |= self.after_universe(d, universe, sync);
                }
                emitted
            }
            Decoded::ArtSync => {
                self.artsync_mode = true;
                let mut emitted = false;
                for d in 0..self.devices.len() {
                    let dev = &mut self.devices[d];
                    if dev.protocol == Protocol::ArtNet && dev.dirty {
                        dev.seen.clear();
                        emitted |= self.complete(d);
                    }
                }
                emitted
            }
            Decoded::SacnData {
                cid,
                universe,
                sequence,
                sync_universe,
                terminated,
                data,
                ..
            } => {
                let Some((_, devs)) = self.universes.get(&(Protocol::Sacn, universe)) else {
                    return false;
                };
                if let Some(&last) = self.sacn_seq.get(&(cid, universe))
                    && !sacn::sequence_is_newer(last, sequence)
                {
                    return false;
                }
                self.sacn_seq.insert((cid, universe), sequence);
                let devs = devs.clone();
                if terminated {
                    for d in devs {
                        let dev = &mut self.devices[d];
                        dev.terminated = true;
                        dev.completed = false;
                        dev.dirty = false;
                        dev.seen.clear();
                    }
                    return self.emit_if_all();
                }
                let sync = sync_universe != 0;
                let mut emitted = false;
                for &d in &devs {
                    emitted |= self.before_universe(d, universe, sync);
                }
                if let Some((routes, _)) = self.universes.get(&(Protocol::Sacn, universe)) {
                    Self::apply(&mut self.chan, routes, 0, data);
                }
                for d in devs {
                    self.devices[d].sync_universe = sync_universe;
                    emitted |= self.after_universe(d, universe, sync);
                }
                emitted
            }
            Decoded::SacnSync { sync_universe, .. } => {
                let mut emitted = false;
                for d in 0..self.devices.len() {
                    let dev = &mut self.devices[d];
                    if dev.protocol == Protocol::Sacn
                        && dev.dirty
                        && dev.sync_universe == sync_universe
                    {
                        dev.seen.clear();
                        emitted |= self.complete(d);
                    }
                }
                emitted
            }
            Decoded::Ddp {
                offset, push, data, ..
            } => {
                let Some((_, d)) = &self.ddp else {
                    return false;
                };
                let d = *d;
                let emitted = self.begin_data(d);
                if let Some((routes, _)) = &self.ddp {
                    Self::apply(&mut self.chan, routes, offset, data);
                }
                self.devices[d].dirty = true;
                if push {
                    self.ddp_push_seen = true;
                }
                let end = u64::from(offset) + data.len() as u64;
                if push || (!self.ddp_push_seen && end >= u64::from(self.devices[d].ddp_end)) {
                    return self.complete(d) | emitted;
                }
                emitted
            }
            _ => false,
        }
    }

    /// Colours of the last completed frame (W folded into RGB for display).
    #[must_use]
    pub fn pixels(&self) -> &[[u8; 3]] {
        &self.rgb
    }

    /// Pixel count of the layout.
    #[must_use]
    pub fn pixel_count(&self) -> usize {
        self.pixel_count
    }
}

#[cfg(test)]
mod tests {
    use lux_model::SchemaTag;
    use lux_output::encode::{artnet, ddp};
    use lux_stage::export::LayoutWire;

    use super::*;

    fn cid(n: u8) -> ControllerId {
        format!("01J00000000000000000000{n:03}").parse().unwrap()
    }

    fn wire(
        c: u8,
        proto: &str,
        first: u32,
        count: u32,
        order: &str,
        address: WireAddress,
    ) -> LayoutWire {
        LayoutWire {
            controller: cid(c),
            port: 1,
            node_offset: 0,
            protocol: proto.into(),
            pixel_first: first,
            count,
            step: 1,
            order: order.into(),
            bytes_per_px: order.len() as u8,
            address,
        }
    }

    fn layout(n: u32, wires: Vec<LayoutWire>) -> LayoutJson {
        LayoutJson {
            schema: SchemaTag::new("luxgraph/layout", 1, 0, 0),
            pixel_count: n,
            bounds: [[0.0; 3], [1.0; 3]],
            emitters: vec![],
            pos: (0..n).map(|i| [i as f32, 0.0, 0.0]).collect(),
            wire_index: vec![],
            wires,
        }
    }

    fn dmx(universe: u16, data: &[u8]) -> Decoded<'_> {
        Decoded::ArtDmx {
            universe,
            sequence: 0,
            physical: 0,
            data,
        }
    }

    #[test]
    fn artnet_grb_two_universes_without_sync() {
        // 200 GRB pixels from universe 0 channel 1: 170 in u0, 30 in u1.
        let l = layout(
            200,
            vec![wire(
                1,
                "artnet",
                0,
                200,
                "GRB",
                WireAddress::Universe {
                    universe: 0,
                    channel: 1,
                },
            )],
        );
        let mut a = Assembler::new(&l, &Filter::default()).unwrap();
        assert_eq!(a.universes(Protocol::ArtNet), vec![0, 1]);
        let mut u0 = [0u8; 510];
        u0[0..3].copy_from_slice(&[10, 20, 30]); // pixel 0: G=10 R=20 B=30
        let mut u1 = [0u8; 90];
        u1[87..90].copy_from_slice(&[1, 2, 3]); // pixel 199
        assert!(!a.feed(&dmx(0, &u0)));
        assert!(a.feed(&dmx(1, &u1)));
        assert_eq!(a.pixels()[0], [20, 10, 30]);
        assert_eq!(a.pixels()[199], [2, 1, 3]);
        assert_eq!(a.frames(), 1);
        // Unknown universe ignored.
        assert!(!a.feed(&dmx(7, &u1)));
    }

    #[test]
    fn artsync_switches_to_sync_mode() {
        let l = layout(
            2,
            vec![wire(
                1,
                "artnet",
                0,
                2,
                "RGB",
                WireAddress::Universe {
                    universe: 3,
                    channel: 1,
                },
            )],
        );
        let mut a = Assembler::new(&l, &Filter::default()).unwrap();
        assert!(a.feed(&dmx(3, &[1, 2, 3, 4, 5, 6])));
        assert!(
            !a.feed(&Decoded::ArtSync),
            "nothing new since the last frame"
        );
        assert!(
            !a.feed(&dmx(3, &[9, 9, 9, 9, 9, 9])),
            "sync mode waits for ArtSync"
        );
        assert_eq!(a.pixels()[0], [1, 2, 3]);
        assert!(a.feed(&Decoded::ArtSync));
        assert_eq!(a.pixels()[1], [9, 9, 9]);
        assert!(!a.feed(&Decoded::ArtSync), "no data since last sync");
    }

    #[test]
    fn sacn_sequence_sync_and_termination() {
        let l = layout(
            1,
            vec![wire(
                2,
                "sacn",
                0,
                1,
                "RGBW",
                WireAddress::Universe {
                    universe: 1,
                    channel: 5,
                },
            )],
        );
        let mut a = Assembler::new(&l, &Filter::default()).unwrap();
        let pkt = |seq: u8, sync: u16, terminated: bool, data: &'static [u8]| Decoded::SacnData {
            cid: [1; 16],
            source_name: "s",
            universe: 1,
            priority: 100,
            sequence: seq,
            sync_universe: sync,
            terminated,
            preview: false,
            force_sync: false,
            data,
        };
        assert!(!a.feed(&pkt(10, 7962, false, &[0, 0, 0, 0, 100, 0, 0, 50])));
        assert!(!a.feed(&Decoded::SacnSync {
            cid: [1; 16],
            sync_universe: 1,
            sequence: 0
        }));
        assert!(a.feed(&Decoded::SacnSync {
            cid: [1; 16],
            sync_universe: 7962,
            sequence: 0
        }));
        assert_eq!(a.pixels()[0], [150, 50, 50]);
        // stale packet discarded
        assert!(!a.feed(&pkt(9, 7962, false, &[0, 0, 0, 0, 1, 1, 1, 1])));
        assert!(!a.feed(&Decoded::SacnSync {
            cid: [1; 16],
            sync_universe: 7962,
            sequence: 1
        }));
        // unsynchronised data completes per universe
        assert!(a.feed(&pkt(11, 0, false, &[0, 0, 0, 0, 1, 2, 3, 0])));
        assert_eq!(a.pixels()[0], [1, 2, 3]);
        assert!(!a.feed(&pkt(12, 0, true, &[0; 8])));
    }

    #[test]
    fn ddp_push_and_reverse_wire() {
        let mut w = wire(3, "ddp", 3, 4, "RGB", WireAddress::Bytes { offset: 6 });
        w.step = -1; // stream pixel 0 = pixel 3
        let l = layout(4, vec![w]);
        let mut a = Assembler::new(&l, &Filter::default()).unwrap();
        let data: Vec<u8> = (0..18).collect();
        let p1 = Decoded::Ddp {
            offset: 0,
            push: false,
            sequence: 1,
            data_type: 0x0B,
            id: 1,
            timecode: None,
            data: &data[..9],
        };
        assert!(!a.feed(&p1));
        let p2 = Decoded::Ddp {
            offset: 9,
            push: true,
            sequence: 2,
            data_type: 0x0B,
            id: 1,
            timecode: None,
            data: &data[9..],
        };
        assert!(a.feed(&p2));
        assert_eq!(a.pixels()[3], [6, 7, 8]);
        assert_eq!(a.pixels()[0], [15, 16, 17]);
    }

    #[test]
    fn multi_device_frame_waits_for_all() {
        let l = layout(
            2,
            vec![
                wire(
                    1,
                    "artnet",
                    0,
                    1,
                    "RGB",
                    WireAddress::Universe {
                        universe: 0,
                        channel: 1,
                    },
                ),
                wire(2, "ddp", 1, 1, "RGB", WireAddress::Bytes { offset: 0 }),
            ],
        );
        let mut a = Assembler::new(&l, &Filter::default()).unwrap();
        assert!(!a.feed(&dmx(0, &[1, 1, 1])));
        let p = Decoded::Ddp {
            offset: 0,
            push: true,
            sequence: 0,
            data_type: 0x0B,
            id: 1,
            timecode: None,
            data: &[2, 2, 2],
        };
        assert!(a.feed(&p));
        assert_eq!(a.pixels(), &[[1, 1, 1], [2, 2, 2]]);
        // DDP silent: Art-Net completing twice emits anyway.
        assert!(!a.feed(&dmx(0, &[3, 3, 3])));
        assert!(a.feed(&dmx(0, &[4, 4, 4])));
        assert_eq!(a.pixels()[0], [3, 3, 3]);
        // Filtering to one controller.
        let only = Filter {
            controller: Some(cid(2)),
            protocols: vec![],
        };
        let mut b = Assembler::new(&l, &only).unwrap();
        assert_eq!(b.protocols(), vec![Protocol::Ddp]);
        assert!(b.feed(&p));
    }

    #[test]
    fn layout_errors_and_warnings() {
        let l = layout(
            4,
            vec![
                wire(1, "ddp", 0, 1, "RGB", WireAddress::Bytes { offset: 0 }),
                wire(2, "ddp", 1, 1, "RGB", WireAddress::Bytes { offset: 0 }),
            ],
        );
        assert_eq!(
            Assembler::new(&l, &Filter::default()).unwrap_err(),
            AssembleError::AmbiguousDdp(2)
        );
        let l = layout(
            4,
            vec![
                wire(1, "artnet", 0, 1, "RGB", WireAddress::Unresolved),
                wire(1, "kinet", 0, 1, "RGB", WireAddress::Bytes { offset: 0 }),
                wire(
                    1,
                    "artnet",
                    3,
                    5,
                    "RGB",
                    WireAddress::Universe {
                        universe: 0,
                        channel: 1,
                    },
                ),
                wire(
                    1,
                    "artnet",
                    0,
                    1,
                    "RG",
                    WireAddress::Universe {
                        universe: 0,
                        channel: 1,
                    },
                ),
            ],
        );
        let a = Assembler::new(&l, &Filter::default()).unwrap();
        assert_eq!(a.warnings().len(), 3, "{:?}", a.warnings());
        let empty = layout(1, vec![]);
        assert_eq!(
            Assembler::new(&empty, &Filter::default()).unwrap_err(),
            AssembleError::NoWires
        );
    }

    #[test]
    fn sixteen_bit_uses_msb() {
        let mut w = wire(
            1,
            "artnet",
            0,
            1,
            "RGB",
            WireAddress::Universe {
                universe: 0,
                channel: 1,
            },
        );
        w.bytes_per_px = 6;
        let l = layout(1, vec![w]);
        let mut a = Assembler::new(&l, &Filter::default()).unwrap();
        assert!(a.feed(&dmx(0, &[0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC])));
        assert_eq!(a.pixels()[0], [0x12, 0x56, 0x9A]);
    }

    /// Encoded packets round-trip through the real decoder into the assembler.
    #[test]
    fn end_to_end_with_real_packets() {
        use lux_output::decode::decode;
        let l = layout(
            3,
            vec![wire(
                1,
                "ddp",
                0,
                3,
                "RGB",
                WireAddress::Bytes { offset: 0 },
            )],
        );
        let mut a = Assembler::new(&l, &Filter::default()).unwrap();
        let mut buf = [0u8; 64];
        let h = ddp::Header {
            flags: ddp::flags::PUSH,
            sequence: 1,
            data_type: 0x0B,
            id: 1,
            offset: 0,
            length: 0,
            timecode: None,
        };
        let n = ddp::write_packet(&mut buf, &h, &[1, 2, 3, 4, 5, 6, 7, 8, 9]).unwrap();
        assert!(a.feed(&decode(Protocol::Ddp, &buf[..n]).unwrap()));
        assert_eq!(a.pixels()[2], [7, 8, 9]);

        let l = layout(
            1,
            vec![wire(
                1,
                "artnet",
                0,
                1,
                "BGR",
                WireAddress::Universe {
                    universe: 0x123,
                    channel: 1,
                },
            )],
        );
        let mut a = Assembler::new(&l, &Filter::default()).unwrap();
        let port = artnet::PortAddress::from_raw(0x123).unwrap();
        let n = artnet::write_dmx(&mut buf, 1, 0, port, &[1, 2, 3]).unwrap();
        assert!(a.feed(&decode(Protocol::ArtNet, &buf[..n]).unwrap()));
        assert_eq!(a.pixels()[0], [3, 2, 1]);
    }
}
