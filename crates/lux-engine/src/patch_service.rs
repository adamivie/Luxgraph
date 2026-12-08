//! Patch mode on the Control thread (M1e): the 09 C.3 / R18 address queries, the 09 C.5
//! guardrail fixes, and the 07 R10 test-pattern / identify overlays with their bookkeeping.
//!
//! | Request | Work |
//! |---|---|
//! | `patch.lookup` / `patch.find` / `patch.summary` | answered from an [`AddressMap`] built lazily from the installed show's plan and cached per epoch (09 C.3: "built only when a client asks, then cached per plan version") |
//! | `patch.guardrails` | the plan's [`Guardrail`]s with each fix converted to the commands `patch.fix` would apply |
//! | `patch.fix` | [`fix_commands`]: the fix's [`FixEdit`]s → `StageCommand::SetStartAddress` / `Set` / `StageCommand::MoveRun`, applied by the Control service as **one** undoable batch |
//! | `output.test_pattern` | a Render overlay ([`Engine::start_overlay`]) on the controller / port / everything |
//! | `output.identify {controller, port?}` | the emergency identify on Output (`OutputCmd::Identify`, works while Render is stalled) |
//! | `output.identify {target: {prop}}` | a Render overlay on the prop's patched pixels |
//! | `output.test_pattern {target: {prop}}` | a Render overlay on the prop's patched pixels, numbered along the prop's wire nodes (M1c B6) |
//! | `output.wire_byte` | a Render overlay lighting one colour component of the port's first pixel: the component the plan's wire order puts on byte `byte`, so exactly that wire byte is lit (M1c B7a) |
//! | `output.color_order.apply` | [`color_order_commands`]: the wizard answers → `Set …/color_order`, applied as one batch (M1c B7b) |
//!
//! Overlays end on request, after `duration_s` (identify; default 10 s), on panic and on
//! blackout (Render clears its overlay itself on both; [`PatchService::clear`] /
//! [`PatchService::tick`] forget the bookkeeping and stop the Output identify). After a
//! recompile that changed the patch or the PixelTable, the active Render overlay is rebuilt for
//! the new table ([`PatchService::on_install`]). No limiter or cap is applied: the overlay
//! level is the user's multiplier (default 1).

use std::sync::Arc;
use std::time::{Duration, Instant};

use lux_api::LuxError;
use lux_api::patch::{
    ActiveOverlay, AddrPartInfo, ControllerSummaryInfo, GuardrailInfo, IdentifyParams,
    PatchFindParams, PatchFindResult, PatchFixInfo, PatchFixParams, PatchGuardrailsResult,
    PatchLookupResult, PatchRequest, PatchSummaryParams, PatchSummaryResult, PixelAddrInfo,
    PortSummaryInfo, RunKind, RunStartInfo, RunStatus as RunStatusInfo, RunSummaryInfo,
    SeenColor as WireSeen, TestPattern as WirePattern, TestPatternParams, UniverseSpanInfo,
    UniverseUseInfo, WireByteParams, component_letter,
};
use lux_commands::{Command, DocPath, SetProperty, StageCommand, stage_ops::RunRef};
use lux_core::id::{ControllerId, PropId};
use lux_core::time::Epoch;
use lux_model::Document;
use lux_model::doc::patch::StartAddress;
use lux_model::doc::stage::{EmitterId, PortRun};
use lux_output::OutputCmd;
use lux_output::address::{AddrPart, AddressMap};
use lux_output::guardrails::{FixEdit, Guardrail, RunAt};
use lux_output::plan::{DevicePlan, NodeAddress, RunStatus};
use lux_output::render_overlay::{OverlayCoverage, OverlaySpan, OverlayTarget, coverage};
use lux_output::test_pattern::TestPattern;
use lux_stage::{PatchTable, PixelTable};
use serde_json::Value;

use crate::engine::{Engine, EngineError};
use crate::show::CompiledShow;

/// What the active Render overlay covers.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RenderTarget {
    /// `output.test_pattern` on a controller / port / everything.
    Pattern(OverlayTarget),
    /// `output.identify {target: {prop}}`.
    Prop(PropId),
    /// `output.test_pattern {target: {prop}}`.
    PropPattern(PropId),
    /// `output.wire_byte`: the port's first pixel.
    WireByte {
        /// Controller.
        controller: ControllerId,
        /// Port.
        port: u16,
        /// Wire byte.
        byte: u8,
    },
}

/// The active Render overlay as Control requested it.
#[derive(Clone, Debug)]
struct RenderReq {
    target: RenderTarget,
    pattern: TestPattern,
    wire: WirePattern,
    level: f32,
    until: Option<Instant>,
    /// Patch and table version the coverage was computed from.
    patch: Arc<PatchTable>,
    topo: u64,
}

/// One emergency identify running on Output.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct IdentifyEntry {
    controller: ControllerId,
    port: Option<u16>,
    until: Option<Instant>,
}

/// Control-thread patch-mode state (one per engine).
#[derive(Debug, Default)]
pub struct PatchService {
    address: Option<(Epoch, Arc<AddressMap>)>,
    render: Option<RenderReq>,
    identify: Vec<IdentifyEntry>,
    was_blackout: bool,
}

fn engine_err(e: &EngineError) -> LuxError {
    match e {
        EngineError::RingFull(_) => LuxError::Busy { retry_after_ms: 20 },
        other => LuxError::internal(other.to_string()),
    }
}

fn no_show() -> LuxError {
    LuxError::internal("no show installed")
}

/// 04 pattern of a wire pattern (same variants).
#[must_use]
pub fn pattern_of(p: WirePattern) -> TestPattern {
    match p {
        WirePattern::SolidR => TestPattern::SolidR,
        WirePattern::SolidG => TestPattern::SolidG,
        WirePattern::SolidB => TestPattern::SolidB,
        WirePattern::SolidW => TestPattern::SolidW,
        WirePattern::ColorOrder => TestPattern::ColorOrder,
        WirePattern::Chase { speed_hz } => TestPattern::Chase { speed_hz },
        WirePattern::SingleNode { k } => TestPattern::SingleNode { k },
        WirePattern::GradientRamp => TestPattern::GradientRamp,
        WirePattern::Count => TestPattern::Count,
        WirePattern::FullWhite => TestPattern::FullWhite,
    }
}

/// `duration_s` → deadline (`None` = until stopped).
fn deadline(duration_s: Option<f32>, now: Instant) -> Option<Instant> {
    let s = duration_s.unwrap_or(IdentifyParams::DEFAULT_DURATION_S);
    (s > 0.0).then(|| now + Duration::from_secs_f32(s.min(86_400.0)))
}

/// The part of `covered` inside table pixels `[lo, hi)`, keeping each span's run numbering.
#[must_use]
pub fn clip_coverage(covered: &OverlayCoverage, lo: u32, hi: u32) -> OverlayCoverage {
    let mut spans = Vec::new();
    for s in &covered.spans {
        let fp = i64::from(s.first_pixel);
        let len = i64::from(s.len);
        let (lo, hi) = (i64::from(lo), i64::from(hi));
        let (k0, k1) = if s.step >= 0 {
            ((lo - fp).max(0), (hi - fp).min(len))
        } else {
            ((fp - hi + 1).max(0), (fp - lo + 1).min(len))
        };
        if k0 >= k1 {
            continue;
        }
        let step = if s.step >= 0 { 1 } else { -1 };
        let (Ok(first_pixel), Ok(n), Ok(k0u)) = (
            u32::try_from(fp + step * k0),
            u32::try_from(k1 - k0),
            u32::try_from(k0),
        ) else {
            continue;
        };
        spans.push(OverlaySpan {
            first_pixel,
            len: n,
            step: s.step,
            node: s.node.saturating_add(k0u),
            nodes: s.nodes,
        });
    }
    OverlayCoverage { spans }
}

/// Pixels `[first, first + len)` of prop `prop` in `table`.
fn prop_range(table: &PixelTable, prop: PropId) -> Option<(u32, u32)> {
    let e = table.emitter_index(&EmitterId::Prop(prop))?;
    let r = table.emitters.get(e as usize)?;
    Some((r.first, r.first.saturating_add(r.len)))
}

fn part_info(p: &AddrPart) -> AddrPartInfo {
    AddrPartInfo {
        universe: p.universe,
        channel: p.channel,
        len: p.len,
        component0: p.component0,
    }
}

/// Prop and node within the prop of table pixel `pixel`.
fn pixel_owner(table: &PixelTable, pixel: u32) -> Option<(PropId, u32)> {
    let id = table.identity.get(pixel as usize)?;
    match table.emitter_ids.get(id.emitter as usize)? {
        EmitterId::Prop(p) => Some((*p, id.wire)),
        EmitterId::Fixture(_) => None,
    }
}

fn controller_name(doc: &Document, c: ControllerId) -> String {
    doc.stage
        .controllers
        .get(&c)
        .map(|c| c.name.to_string())
        .unwrap_or_default()
}

/// Converts one fix edit to the command that performs it.
///
/// # Errors
/// `InvalidParams` if a document path of the fix does not parse.
pub fn edit_command(e: &FixEdit) -> Result<Command, LuxError> {
    let run = |r: &RunAt| RunRef {
        controller: r.controller,
        port: r.port,
        index: r.index,
    };
    Ok(match e {
        FixEdit::SetStart { run: r, start } => Command::Stage(StageCommand::SetStartAddress {
            run: run(r),
            start: *start,
        }),
        FixEdit::Set { path, value } => Command::Set(SetProperty {
            path: DocPath::parse(path).map_err(|e| LuxError::InvalidParams {
                message: e.to_string(),
                path: Some(path.clone()),
            })?,
            value: value.clone(),
            expect: None,
        }),
        FixEdit::MoveRun { from, to } => Command::Stage(StageCommand::MoveRun {
            from: run(from),
            to: run(to),
        }),
    })
}

fn find_guardrail<'a>(
    guardrails: &'a [Guardrail],
    code: &str,
    target: Option<&str>,
) -> Option<&'a Guardrail> {
    guardrails.iter().find(|g| {
        g.diagnostic.code == code
            && target.is_none_or(|t| g.diagnostic.target.as_deref() == Some(t))
    })
}

/// The undo label and commands of fix `p.fix` of the guardrail `p.code` / `p.target` raised by
/// `show`'s plan.
///
/// # Errors
/// `NotFound` if the plan raises no such guardrail or it has no such fix.
pub fn fix_commands(
    show: &CompiledShow,
    p: &PatchFixParams,
) -> Result<(String, Vec<Command>), LuxError> {
    let g = find_guardrail(&show.output_plan.guardrails, &p.code, p.target.as_deref()).ok_or_else(
        || LuxError::NotFound {
            what: "guardrail".to_owned(),
            id: match &p.target {
                Some(t) => format!("{} at {t}", p.code),
                None => p.code.clone(),
            },
        },
    )?;
    let fix = g
        .fixes
        .get(p.fix as usize)
        .ok_or_else(|| LuxError::NotFound {
            what: "guardrail fix".to_owned(),
            id: p.fix.to_string(),
        })?;
    let commands = fix
        .edits
        .iter()
        .map(edit_command)
        .collect::<Result<Vec<_>, _>>()?;
    Ok((format!("{}: {}", g.diagnostic.code, fix.label), commands))
}

impl PatchService {
    /// Fresh state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The address map of `show`'s plan (built on the first request after a swap).
    pub fn address_map(&mut self, show: &CompiledShow) -> Arc<AddressMap> {
        if let Some((epoch, map)) = &self.address
            && *epoch == show.epoch
        {
            return Arc::clone(map);
        }
        let map = Arc::new(AddressMap::build(
            &show.output_plan,
            &show.stage.patch,
            show.stage.table().len,
        ));
        self.address = Some((show.epoch, Arc::clone(&map)));
        map
    }

    /// Answers a `patch.*` query from the installed `show`; `doc` supplies names.
    ///
    /// # Errors
    /// `NotFound` for an unknown controller.
    pub fn query(
        &mut self,
        show: &CompiledShow,
        doc: &Document,
        req: &PatchRequest,
    ) -> Result<Value, LuxError> {
        let epoch = show.epoch.0;
        let v = match req {
            PatchRequest::Lookup(p) => {
                let map = self.address_map(show);
                let addr = map.lookup(p.pixel).map(|a| {
                    let owner = pixel_owner(show.stage.table(), p.pixel);
                    PixelAddrInfo {
                        pixel: p.pixel,
                        prop: owner.map(|o| o.0),
                        prop_name: owner
                            .and_then(|(id, _)| doc.stage.props.get(&id))
                            .map(|pr| pr.name.to_string()),
                        prop_node: owner.map(|o| o.1),
                        controller: a.controller,
                        controller_name: controller_name(doc, a.controller),
                        port: a.port,
                        node: a.node,
                        parts: a.parts.iter().map(part_info).collect(),
                        byte: a.byte,
                        bytes_per_px: a.bytes_per_px,
                        order: a.order.clone(),
                    }
                });
                serde_json::to_value(PatchLookupResult { epoch, addr })
            }
            PatchRequest::Find(p) => {
                let map = self.address_map(show);
                serde_json::to_value(find(&map, show, epoch, p)?)
            }
            PatchRequest::Summary(p) => {
                let map = self.address_map(show);
                serde_json::to_value(summary(&map, show, doc, epoch, p)?)
            }
            PatchRequest::Guardrails => {
                serde_json::to_value(guardrails(&show.output_plan.guardrails, epoch))
            }
            _ => {
                return Err(LuxError::MethodNotFound {
                    method: "patch request (not available in this engine build)".to_owned(),
                });
            }
        };
        v.map_err(LuxError::internal)
    }

    /// `output.test_pattern`.
    ///
    /// # Errors
    /// `NotFound` for an unknown controller / port, `Busy` if Render is not draining.
    pub fn test_pattern(
        &mut self,
        engine: &mut Engine,
        p: &TestPatternParams,
    ) -> Result<(), LuxError> {
        let show = engine.show().ok_or_else(no_show)?;
        if !p.on {
            if matches!(
                self.render.as_ref().map(|r| &r.target),
                Some(RenderTarget::Pattern(_) | RenderTarget::PropPattern(_))
            ) {
                self.stop_render(engine)?;
            }
            return Ok(());
        }
        let target = match (p.controller, p.port, &p.target) {
            (None, _, Some(t)) => RenderTarget::PropPattern(t.prop),
            (None, _, None) => RenderTarget::Pattern(OverlayTarget::All),
            (Some(c), port, _) => {
                check_controller(&show, c, port)?;
                RenderTarget::Pattern(port.map_or(OverlayTarget::Controller(c), |port| {
                    OverlayTarget::Port(c, port)
                }))
            }
        };
        let wire = p
            .pattern
            .ok_or_else(|| LuxError::invalid_params("missing `pattern`"))?;
        self.start_render(engine, &show, target, wire, p.level.unwrap_or(1.0), None)
    }

    /// `output.wire_byte` (colour-order wizard): lights wire byte `p.byte` of the port's first
    /// pixel at full level. The Render overlay sets the one colour component that the plan's
    /// wire order sends on that byte, so the user sees what the hardware does with the byte
    /// whatever the document's colour order claims. Ends with `on: false`, panic and blackout.
    ///
    /// # Errors
    /// `NotFound` for an unknown controller / port, `InvalidParams` for a byte the port does
    /// not have, `Busy` if Render is not draining.
    pub fn wire_byte(&mut self, engine: &mut Engine, p: &WireByteParams) -> Result<(), LuxError> {
        p.validate()?;
        let show = engine.show().ok_or_else(no_show)?;
        let target = RenderTarget::WireByte {
            controller: p.controller,
            port: p.port,
            byte: p.byte,
        };
        if !p.on {
            if matches!(
                self.render.as_ref().map(|r| &r.target),
                Some(RenderTarget::WireByte { .. })
            ) {
                self.stop_render(engine)?;
            }
            return Ok(());
        }
        check_controller(&show, p.controller, Some(p.port))?;
        let wire = wire_byte_pattern(&show, p.controller, p.port, p.byte)?;
        self.start_render(engine, &show, target, wire, 1.0, None)
    }

    /// `output.identify`.
    ///
    /// # Errors
    /// `NotFound` for an unknown controller / port / prop, `InvalidParams` for a prop without
    /// patched pixels, `Busy` if Render / Output are not draining.
    pub fn identify(
        &mut self,
        engine: &mut Engine,
        p: &IdentifyParams,
        now: Instant,
    ) -> Result<(), LuxError> {
        let show = engine.show().ok_or_else(no_show)?;
        match (p.controller, &p.target, p.on) {
            (Some(c), _, true) => {
                check_controller(&show, c, p.port)?;
                engine
                    .output_cmd(OutputCmd::Identify {
                        controller: c,
                        port: p.port,
                        on: true,
                    })
                    .map_err(|e| engine_err(&e))?;
                self.identify
                    .retain(|e| !(e.controller == c && e.port == p.port));
                self.identify.push(IdentifyEntry {
                    controller: c,
                    port: p.port,
                    until: deadline(p.duration_s, now),
                });
                Ok(())
            }
            (Some(c), _, false) => {
                engine
                    .output_cmd(OutputCmd::Identify {
                        controller: c,
                        port: p.port,
                        on: false,
                    })
                    .map_err(|e| engine_err(&e))?;
                self.identify
                    .retain(|e| !(e.controller == c && e.port == p.port));
                Ok(())
            }
            (None, Some(t), true) => self.start_render(
                engine,
                &show,
                RenderTarget::Prop(t.prop),
                WirePattern::SolidW,
                1.0,
                deadline(p.duration_s, now),
            ),
            (None, Some(t), false) => {
                if self.render.as_ref().map(|r| &r.target) == Some(&RenderTarget::Prop(t.prop)) {
                    self.stop_render(engine)?;
                }
                Ok(())
            }
            (None, None, false) => {
                // Stop every identify.
                if !self.identify.is_empty() {
                    engine
                        .output_cmd(OutputCmd::IdentifyClearAll)
                        .map_err(|e| engine_err(&e))?;
                    self.identify.clear();
                }
                if matches!(
                    self.render.as_ref().map(|r| &r.target),
                    Some(RenderTarget::Prop(_))
                ) {
                    self.stop_render(engine)?;
                }
                Ok(())
            }
            (None, None, true) => Err(LuxError::invalid_params("missing `controller` or `target`")),
        }
    }

    fn render_coverage(
        show: &CompiledShow,
        target: &RenderTarget,
    ) -> Result<OverlayCoverage, LuxError> {
        match target {
            RenderTarget::Pattern(t) => Ok(coverage(&show.stage.patch, *t)),
            RenderTarget::Prop(prop) => {
                let (lo, hi) =
                    prop_range(show.stage.table(), *prop).ok_or_else(|| LuxError::NotFound {
                        what: "prop".to_owned(),
                        id: prop.to_string(),
                    })?;
                let c = clip_coverage(&coverage(&show.stage.patch, OverlayTarget::All), lo, hi);
                if c.spans.is_empty() {
                    return Err(LuxError::invalid_params("the prop has no patched pixels"));
                }
                Ok(c)
            }
            RenderTarget::PropPattern(prop) => {
                let c = Self::render_coverage(show, &RenderTarget::Prop(*prop))?;
                Ok(prop_wire_coverage(show.stage.table(), &c))
            }
            RenderTarget::WireByte {
                controller, port, ..
            } => {
                let c = coverage(&show.stage.patch, OverlayTarget::Port(*controller, *port));
                let first = c
                    .spans
                    .iter()
                    .filter(|s| s.len > 0)
                    .min_by_key(|s| s.node)
                    .ok_or_else(|| LuxError::invalid_params("the port has no patched pixels"))?;
                Ok(OverlayCoverage {
                    spans: vec![OverlaySpan {
                        first_pixel: first.first_pixel,
                        len: 1,
                        step: 1,
                        node: 0,
                        nodes: 1,
                    }],
                })
            }
        }
    }

    fn start_render(
        &mut self,
        engine: &mut Engine,
        show: &CompiledShow,
        target: RenderTarget,
        wire: WirePattern,
        level: f32,
        until: Option<Instant>,
    ) -> Result<(), LuxError> {
        let covered = Self::render_coverage(show, &target)?;
        let pattern = pattern_of(wire);
        engine
            .start_overlay(covered, pattern, level)
            .map_err(|e| engine_err(&e))?;
        self.render = Some(RenderReq {
            target,
            pattern,
            wire,
            level,
            until,
            patch: Arc::clone(&show.stage.patch),
            topo: show.stage.table().topo_version,
        });
        Ok(())
    }

    fn stop_render(&mut self, engine: &mut Engine) -> Result<(), LuxError> {
        engine.stop_test_pattern().map_err(|e| engine_err(&e))?;
        self.render = None;
        Ok(())
    }

    /// Panic or blackout: Render already clears its overlay; forget it and stop every Output
    /// identify.
    pub fn clear(&mut self, engine: &mut Engine) {
        self.render = None;
        if !self.identify.is_empty() {
            if let Err(e) = engine.output_cmd(OutputCmd::IdentifyClearAll) {
                tracing::warn!(error = %e, "identify not cleared on Output");
            }
            self.identify.clear();
        }
    }

    /// Auto-off deadlines and the blackout edge (any blackout source: API, REST, CLI, the
    /// API thread's direct override).
    pub fn tick(&mut self, engine: &mut Engine, now: Instant) {
        let blackout = engine.overrides().blackout();
        if blackout && !self.was_blackout {
            self.clear(engine);
        }
        self.was_blackout = blackout;
        if self
            .render
            .as_ref()
            .is_some_and(|r| r.until.is_some_and(|t| now >= t))
            && let Err(e) = self.stop_render(engine)
        {
            tracing::warn!(error = %e, "identify overlay not stopped; retrying");
        }
        let mut i = 0;
        while let Some(e) = self.identify.get(i).copied() {
            if e.until.is_some_and(|t| now >= t) {
                let cmd = OutputCmd::Identify {
                    controller: e.controller,
                    port: e.port,
                    on: false,
                };
                if engine.output_cmd(cmd).is_err() {
                    // Output is not draining; retry on the next tick.
                    i += 1;
                    continue;
                }
                self.identify.remove(i);
            } else {
                i += 1;
            }
        }
    }

    /// A new show was installed: rebuild the Render overlay's coverage if the patch or the
    /// PixelTable changed (the old coverage indexes the old table).
    pub fn on_install(&mut self, engine: &mut Engine, show: &CompiledShow) {
        let Some(req) = self.render.clone() else {
            return;
        };
        if Arc::ptr_eq(&req.patch, &show.stage.patch) && req.topo == show.stage.table().topo_version
        {
            return;
        }
        let r = self.start_render(engine, show, req.target, req.wire, req.level, req.until);
        if let Err(e) = r {
            tracing::warn!(error = %e, "test pattern stopped: its target is gone");
            if let Err(e) = self.stop_render(engine) {
                tracing::warn!(error = %e, "test pattern not stopped");
            }
        }
    }

    /// Active overlays for `engine.status`.
    #[must_use]
    pub fn active(&self) -> Vec<ActiveOverlay> {
        let mut out: Vec<ActiveOverlay> = self
            .identify
            .iter()
            .map(|e| ActiveOverlay {
                kind: "identify".to_owned(),
                controller: Some(e.controller),
                port: e.port,
                prop: None,
                pattern: None,
            })
            .collect();
        if let Some(r) = &self.render {
            out.push(match &r.target {
                RenderTarget::Prop(p) => ActiveOverlay {
                    kind: "identify_prop".to_owned(),
                    controller: None,
                    port: None,
                    prop: Some(*p),
                    pattern: Some(r.wire),
                },
                RenderTarget::PropPattern(p) => ActiveOverlay {
                    kind: "test_pattern".to_owned(),
                    controller: None,
                    port: None,
                    prop: Some(*p),
                    pattern: Some(r.wire),
                },
                RenderTarget::WireByte {
                    controller, port, ..
                } => ActiveOverlay {
                    kind: "wire_byte".to_owned(),
                    controller: Some(*controller),
                    port: Some(*port),
                    prop: None,
                    pattern: Some(r.wire),
                },
                RenderTarget::Pattern(t) => {
                    let (controller, port) = match *t {
                        OverlayTarget::All => (None, None),
                        OverlayTarget::Controller(c) => (Some(c), None),
                        OverlayTarget::Port(c, p) => (Some(c), Some(p)),
                    };
                    ActiveOverlay {
                        kind: "test_pattern".to_owned(),
                        controller,
                        port,
                        prop: None,
                        pattern: Some(r.wire),
                    }
                }
            });
        }
        out
    }

    /// The 04 pattern of the active Render overlay (tests, logs).
    #[must_use]
    pub fn render_pattern(&self) -> Option<TestPattern> {
        self.render.as_ref().map(|r| r.pattern)
    }
}

/// `covered` (one prop's pixels) re-numbered along the prop's wire nodes: one span per run of
/// pixels with consecutive table indices and consecutive wire nodes, `node` = the wire node and
/// `nodes` = the prop's node count, so `single_node.k` lights the prop's node `k` and the
/// other patterns run along the prop rather than along each port run.
#[must_use]
pub fn prop_wire_coverage(table: &PixelTable, covered: &OverlayCoverage) -> OverlayCoverage {
    let mut pixels: Vec<u32> = covered
        .spans
        .iter()
        .flat_map(|s| {
            (0..s.len).filter_map(move |k| {
                let off = i64::from(k) * i64::from(s.step);
                u32::try_from(i64::from(s.first_pixel) + off).ok()
            })
        })
        .collect();
    pixels.sort_unstable();
    pixels.dedup();
    let node_count = |px: u32| {
        let id = table.identity.get(px as usize)?;
        table
            .emitters
            .get(id.emitter as usize)
            .map(|e| e.node_count)
    };
    let mut spans: Vec<OverlaySpan> = Vec::new();
    for px in pixels {
        let Some(wire) = table.identity.get(px as usize).map(|id| id.wire) else {
            continue;
        };
        if let Some(last) = spans.last_mut()
            && last.first_pixel.checked_add(last.len) == Some(px)
            && last.node.checked_add(last.len) == Some(wire)
        {
            last.len += 1;
            continue;
        }
        spans.push(OverlaySpan {
            first_pixel: px,
            len: 1,
            step: 1,
            node: wire,
            nodes: node_count(px).unwrap_or(1).max(1),
        });
    }
    OverlayCoverage { spans }
}

/// The solid pattern that lights exactly wire byte `byte` of `controller`/`port`: the colour
/// component the plan's wire order (`PortPlan.order`, e.g. `"GRB"`) sends on that byte.
///
/// # Errors
/// `NotFound` for an unknown port, `InvalidParams` for a byte the pixel does not have or a
/// component the wizard cannot light on its own.
pub fn wire_byte_pattern(
    show: &CompiledShow,
    controller: ControllerId,
    port: u16,
    byte: u8,
) -> Result<WirePattern, LuxError> {
    let order = port_order(show, controller, port)?;
    match order.chars().nth(usize::from(byte)) {
        Some('R') => Ok(WirePattern::SolidR),
        Some('G') => Ok(WirePattern::SolidG),
        Some('B') => Ok(WirePattern::SolidB),
        Some('W') => Ok(WirePattern::SolidW),
        Some(c) => Err(LuxError::invalid_params(format!(
            "wire byte {byte} carries `{c}`, which the colour-order wizard cannot light alone"
        ))),
        None => Err(LuxError::invalid_params(format!(
            "the port's pixels have {} bytes; there is no byte {byte}",
            order.chars().count()
        ))),
    }
}

/// Wire order letters of a port in the installed plan.
fn port_order(
    show: &CompiledShow,
    controller: ControllerId,
    port: u16,
) -> Result<String, LuxError> {
    show.output_plan
        .device_index(controller)
        .and_then(|d| show.output_plan.devices.get(d))
        .and_then(|d| d.ports.iter().find(|p| p.index == port))
        .map(|p| p.order.clone())
        .ok_or_else(|| LuxError::NotFound {
            what: "port".to_owned(),
            id: format!("{controller}/{port}"),
        })
}

/// The undo label and the command of `output.color_order.apply`: the wizard answers (one per
/// wire byte of the port's IC, whose emitters are the plan's wire order letters) → the colour
/// order, written to the port's `color_order` in one `Set`.
///
/// # Errors
/// `NotFound` for an unknown controller / port, `InvalidParams` with the wizard's reason when
/// the answers are not a permutation of the IC's emitters.
pub fn color_order_commands(
    show: &CompiledShow,
    doc: &Document,
    p: &lux_api::patch::ColorOrderApplyParams,
) -> Result<(String, Vec<Command>), LuxError> {
    use lux_ic::Emitter;
    use lux_output::color_order::{SeenColor, order_from_answers};
    let order = port_order(show, p.controller, p.port)?;
    let emitters: Vec<Emitter> = order
        .chars()
        .map(|c| match c {
            'R' => Ok(Emitter::R),
            'G' => Ok(Emitter::G),
            'B' => Ok(Emitter::B),
            'W' => Ok(Emitter::W),
            other => Err(LuxError::invalid_params(format!(
                "the port's IC has a `{other}` channel the wizard cannot identify"
            ))),
        })
        .collect::<Result<_, _>>()?;
    let answers: Vec<SeenColor> = p
        .answers
        .iter()
        .map(|a| match a {
            WireSeen::Red => SeenColor::Red,
            WireSeen::Green => SeenColor::Green,
            WireSeen::Blue => SeenColor::Blue,
            WireSeen::White => SeenColor::White,
            WireSeen::Nothing => SeenColor::Nothing,
        })
        .collect();
    let found = order_from_answers(&answers, &emitters)
        .map_err(|e| LuxError::invalid_params(e.to_string()))?;
    let pos = doc
        .stage
        .controllers
        .get(&p.controller)
        .and_then(|c| c.ports.iter().position(|q| q.index == p.port))
        .ok_or_else(|| LuxError::NotFound {
            what: "port".to_owned(),
            id: format!("{}/{}", p.controller, p.port),
        })?;
    let path = format!(
        "/stage/controllers/{}/ports/{pos}/color_order",
        p.controller
    );
    let value = serde_json::to_value(&found).map_err(LuxError::internal)?;
    let label = format!(
        "Colour order {}",
        value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned)
    );
    Ok((
        label,
        vec![Command::Set(SetProperty {
            path: DocPath::parse(&path).map_err(|e| LuxError::InvalidParams {
                message: e.to_string(),
                path: Some(path.clone()),
            })?,
            value,
            expect: None,
        })],
    ))
}

/// `patch.summary {detail}` rows of one controller's ports: every document run of the port with
/// its resolved addresses and status.
fn port_runs(
    doc: &Document,
    dev: Option<&DevicePlan>,
    controller: ControllerId,
    port: u16,
) -> Vec<RunSummaryInfo> {
    let Some(c) = doc.stage.controllers.get(&controller) else {
        return Vec::new();
    };
    let Some(dport) = c.ports.iter().find(|p| p.index == port) else {
        return Vec::new();
    };
    let pplan = dev.and_then(|d| d.ports.iter().find(|p| p.index == port));
    let first_part = |n: u32| -> (Option<AddrPartInfo>, Option<u32>) {
        match pplan.and_then(|pp| pp.node_address(n)) {
            Some(NodeAddress::Universe { universe, ch }) => (
                u16::try_from(universe)
                    .ok()
                    .zip(u16::try_from(ch + 1).ok())
                    .map(|(universe, channel)| AddrPartInfo {
                        universe,
                        channel,
                        len: pplan.map_or(3, |pp| pp.bytes_per_px),
                        component0: 0,
                    }),
                None,
            ),
            Some(NodeAddress::Bytes(b)) => (None, Some(b)),
            None => (None, None),
        }
    };
    dport
        .runs
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let index = u32::try_from(i).unwrap_or(u32::MAX);
            let plan = dev.and_then(|d| d.runs.iter().find(|x| x.port == port && x.run == index));
            match r {
                PortRun::Gap { nodes } => RunSummaryInfo {
                    index,
                    kind: RunKind::Gap,
                    prop: None,
                    prop_name: None,
                    string: None,
                    nodes: *nodes,
                    first: None,
                    last: None,
                    byte_first: None,
                    byte_last: None,
                    start: RunStartInfo::Auto,
                    status: RunStatusInfo::Ok,
                },
                PortRun::String {
                    emitter,
                    string,
                    nodes,
                    mirror,
                    start,
                } => {
                    let prop = match emitter {
                        EmitterId::Prop(p) => Some(*p),
                        EmitterId::Fixture(_) => None,
                    };
                    let (first, byte_first, last, byte_last) =
                        plan.map_or((None, None, None, None), |pl| {
                            let (f, bf) = first_part(pl.node);
                            let (l, bl) = first_part(pl.node + pl.nodes.saturating_sub(1));
                            (f, bf, l, bl)
                        });
                    let wanted = nodes.as_ref().map(|r| r.end.saturating_sub(r.start));
                    let status = match plan {
                        None => RunStatusInfo::Disabled,
                        Some(pl) if matches!(pl.status, RunStatus::Overlaps { .. }) => {
                            RunStatusInfo::Overlaps
                        }
                        Some(pl) if wanted.is_some_and(|w| pl.nodes < w) => {
                            RunStatusInfo::Truncated
                        }
                        Some(_) if *mirror => RunStatusInfo::Duplicate,
                        Some(_) if !c.enabled => RunStatusInfo::Disabled,
                        Some(_) => RunStatusInfo::Ok,
                    };
                    RunSummaryInfo {
                        index,
                        kind: RunKind::String,
                        prop,
                        prop_name: prop
                            .and_then(|p| doc.stage.props.get(&p))
                            .map(|p| p.name.to_string()),
                        string: Some(*string),
                        nodes: plan.map_or(0, |pl| pl.nodes),
                        first,
                        last,
                        byte_first,
                        byte_last,
                        start: match start {
                            StartAddress::Pin { universe, channel } => RunStartInfo::Pin {
                                universe: *universe,
                                channel: *channel,
                            },
                            _ => RunStartInfo::Auto,
                        },
                        status,
                    }
                }
            }
        })
        .collect()
}

/// `patch.summary {detail}` channel spans of one universe of `controller`, with overlaps
/// flagged.
fn universe_spans(
    map: &AddressMap,
    table: &PixelTable,
    controller: ControllerId,
    universe: u16,
) -> Vec<UniverseSpanInfo> {
    let mut spans: Vec<UniverseSpanInfo> = map
        .by_universe
        .iter()
        .filter(|u| u.controller == controller && u.universe == universe)
        .flat_map(|u| u.spans.iter())
        .map(|s| UniverseSpanInfo {
            first_channel: s.channel,
            len: s.len,
            prop: pixel_owner(table, s.first_pixel).map(|o| o.0),
            first_pixel: s.first_pixel,
            conflict: false,
        })
        .collect();
    spans.sort_by_key(|s| (s.first_channel, s.first_pixel));
    let ends: Vec<u32> = spans
        .iter()
        .map(|s| u32::from(s.first_channel) + u32::from(s.len))
        .collect();
    let mut max_end = 0u32;
    let mut overlapping = vec![false; spans.len()];
    for (i, s) in spans.iter().enumerate() {
        if u32::from(s.first_channel) < max_end {
            overlapping[i] = true;
            // Mark every earlier span this one overlaps.
            for (j, e) in ends.iter().enumerate().take(i) {
                if *e > u32::from(s.first_channel) {
                    overlapping[j] = true;
                }
            }
        }
        max_end = max_end.max(ends.get(i).copied().unwrap_or(0));
    }
    for (s, o) in spans.iter_mut().zip(overlapping) {
        s.conflict = o;
    }
    spans
}

/// The controller must be in the output plan (and have the port, if given).
fn check_controller(
    show: &CompiledShow,
    c: ControllerId,
    port: Option<u16>,
) -> Result<(), LuxError> {
    let Some(d) = show.output_plan.device_index(c) else {
        return Err(LuxError::NotFound {
            what: "output controller".to_owned(),
            id: c.to_string(),
        });
    };
    if let Some(port) = port {
        let has = show
            .output_plan
            .devices
            .get(d)
            .is_some_and(|dev| dev.ports.iter().any(|p| p.index == port));
        if !has {
            return Err(LuxError::NotFound {
                what: "port".to_owned(),
                id: format!("{c}/{port}"),
            });
        }
    }
    Ok(())
}

fn find(
    map: &AddressMap,
    show: &CompiledShow,
    epoch: u64,
    p: &PatchFindParams,
) -> Result<PatchFindResult, LuxError> {
    let found = match (p.controller, p.universe, p.channel, p.byte) {
        (Some(c), _, _, Some(byte)) => map.find_byte(c, byte).map(|f| (c, f)),
        (Some(c), Some(u), Some(ch), None) => map.find_component(c, u, ch).map(|f| (c, f)),
        (None, Some(u), Some(ch), None) => map
            .by_universe
            .iter()
            .filter(|us| us.universe == u)
            .find_map(|us| {
                map.find_component(us.controller, u, ch)
                    .map(|f| (us.controller, f))
            }),
        _ => {
            return Err(LuxError::invalid_params(
                "give `universe` and `channel`, or `controller` and `byte`",
            ));
        }
    };
    if let Some(c) = p.controller
        && show.output_plan.device_index(c).is_none()
    {
        return Err(LuxError::NotFound {
            what: "output controller".to_owned(),
            id: c.to_string(),
        });
    }
    let Some((controller, f)) = found else {
        return Ok(PatchFindResult {
            epoch,
            unused: true,
            pixel: None,
            prop: None,
            controller: None,
            port: None,
            component: None,
            wire_order: None,
        });
    };
    let order = map.lookup(f.pixel).map(|a| a.order.clone());
    Ok(PatchFindResult {
        epoch,
        unused: false,
        pixel: Some(f.pixel),
        prop: pixel_owner(show.stage.table(), f.pixel).map(|o| o.0),
        controller: Some(controller),
        port: Some(f.port),
        component: order
            .as_deref()
            .and_then(|o| component_letter(o, f.component)),
        wire_order: order,
    })
}

fn summary(
    map: &AddressMap,
    show: &CompiledShow,
    doc: &Document,
    epoch: u64,
    p: &PatchSummaryParams,
) -> Result<PatchSummaryResult, LuxError> {
    let rows: Vec<_> = match p.controller {
        Some(c) => vec![
            map.summary_of(c)
                .cloned()
                .ok_or_else(|| LuxError::NotFound {
                    what: "output controller".to_owned(),
                    id: c.to_string(),
                })?,
        ],
        None => map.summary(),
    };
    Ok(PatchSummaryResult {
        epoch,
        controllers: rows
            .into_iter()
            .map(|s| {
                let dev = show
                    .output_plan
                    .device_index(s.controller)
                    .and_then(|d| show.output_plan.devices.get(d));
                ControllerSummaryInfo {
                    controller: s.controller,
                    name: controller_name(doc, s.controller),
                    universes: s.universes.map(|(a, b)| [a, b]),
                    pixels: s.pixels,
                    channels: s.channels,
                    ports: s
                        .ports
                        .iter()
                        .map(|q| PortSummaryInfo {
                            port: q.port,
                            pixels: q.pixels,
                            first: q.first.as_ref().map(part_info),
                            last: q.last.as_ref().map(part_info),
                            runs: if p.detail {
                                port_runs(doc, dev.map(Arc::as_ref), s.controller, q.port)
                            } else {
                                Vec::new()
                            },
                        })
                        .collect(),
                    universe_use: s
                        .universe_use
                        .iter()
                        .map(|u| UniverseUseInfo {
                            universe: u.universe,
                            channels: u.channels,
                            spans: if p.detail {
                                universe_spans(map, show.stage.table(), s.controller, u.universe)
                            } else {
                                Vec::new()
                            },
                        })
                        .collect(),
                }
            })
            .collect(),
    })
}

fn guardrails(gs: &[Guardrail], epoch: u64) -> PatchGuardrailsResult {
    PatchGuardrailsResult {
        epoch,
        guardrails: gs
            .iter()
            .filter_map(|g| {
                let diagnostic = serde_json::to_value(&g.diagnostic)
                    .ok()
                    .and_then(|v| serde_json::from_value(v).ok())?;
                let fixes = g
                    .fixes
                    .iter()
                    .map(|f| PatchFixInfo {
                        label: f.label.clone(),
                        commands: f
                            .edits
                            .iter()
                            .filter_map(|e| edit_command(e).ok())
                            .filter_map(|c| serde_json::to_value(c).ok())
                            .collect(),
                    })
                    .collect();
                Some(GuardrailInfo { diagnostic, fixes })
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(first_pixel: u32, len: u32, step: i8, node: u32) -> OverlaySpan {
        OverlaySpan {
            first_pixel,
            len,
            step,
            node,
            nodes: 100,
        }
    }

    #[test]
    fn clipping_keeps_run_numbering_both_directions() {
        let c = OverlayCoverage {
            spans: vec![span(10, 10, 1, 0), span(39, 10, -1, 5), span(60, 5, 1, 0)],
        };
        let got = clip_coverage(&c, 15, 35);
        // Forward span: pixels 15..20 are nodes 5..10.
        assert_eq!(got.spans[0], span(15, 5, 1, 5));
        // Reverse span 39, 38, … 30: inside [15, 35) are 34..=30 (k = 5..10).
        assert_eq!(got.spans[1], span(34, 5, -1, 10));
        assert_eq!(got.spans.len(), 2);
        assert!(clip_coverage(&c, 0, 5).spans.is_empty());
    }

    #[test]
    fn fix_edits_become_commands() {
        let c: ControllerId = ControllerId::from_u128(7);
        let at = RunAt {
            controller: c,
            port: 2,
            index: 1,
        };
        let cmd = edit_command(&FixEdit::SetStart {
            run: at,
            start: lux_model::doc::patch::StartAddress::Auto,
        })
        .unwrap_or_else(|e| panic!("{e}"));
        assert!(matches!(
            cmd,
            Command::Stage(StageCommand::SetStartAddress { run, .. }) if run.port == 2 && run.index == 1
        ));
        let cmd = edit_command(&FixEdit::Set {
            path: format!("/stage/controllers/{c}/output/protocol/layout/split_pixels"),
            value: serde_json::json!(false),
        })
        .unwrap_or_else(|e| panic!("{e}"));
        assert!(matches!(cmd, Command::Set(_)));
        assert!(
            edit_command(&FixEdit::Set {
                path: "no slash".to_owned(),
                value: Value::Null,
            })
            .is_err()
        );
    }

    #[test]
    fn deadlines() {
        let now = Instant::now();
        assert_eq!(deadline(Some(0.0), now), None);
        assert_eq!(deadline(Some(2.0), now), Some(now + Duration::from_secs(2)));
        assert_eq!(deadline(None, now), Some(now + Duration::from_secs(10)));
    }
}
