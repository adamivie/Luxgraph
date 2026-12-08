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
    PortSummaryInfo, TestPattern as WirePattern, TestPatternParams, UniverseUseInfo,
    component_letter,
};
use lux_commands::{Command, DocPath, SetProperty, StageCommand, stage_ops::RunRef};
use lux_core::id::{ControllerId, PropId};
use lux_core::time::Epoch;
use lux_model::Document;
use lux_model::doc::stage::EmitterId;
use lux_output::OutputCmd;
use lux_output::address::{AddrPart, AddressMap};
use lux_output::guardrails::{FixEdit, Guardrail, RunAt};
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
                serde_json::to_value(summary(&map, doc, epoch, p)?)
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
                Some(RenderTarget::Pattern(_))
            ) {
                self.stop_render(engine)?;
            }
            return Ok(());
        }
        let target = match (p.controller, p.port) {
            (None, _) => OverlayTarget::All,
            (Some(c), port) => {
                check_controller(&show, c, port)?;
                port.map_or(OverlayTarget::Controller(c), |port| {
                    OverlayTarget::Port(c, port)
                })
            }
        };
        let wire = p
            .pattern
            .ok_or_else(|| LuxError::invalid_params("missing `pattern`"))?;
        self.start_render(
            engine,
            &show,
            RenderTarget::Pattern(target),
            wire,
            p.level.unwrap_or(1.0),
            None,
        )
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
            .map(|s| ControllerSummaryInfo {
                controller: s.controller,
                name: controller_name(doc, s.controller),
                universes: s.universes.map(|(a, b)| [a, b]),
                pixels: s.pixels,
                channels: s.channels,
                ports: s
                    .ports
                    .iter()
                    .map(|p| PortSummaryInfo {
                        port: p.port,
                        pixels: p.pixels,
                        first: p.first.as_ref().map(part_info),
                        last: p.last.as_ref().map(part_info),
                    })
                    .collect(),
                universe_use: s
                    .universe_use
                    .iter()
                    .map(|u| UniverseUseInfo {
                        universe: u.universe,
                        channels: u.channels,
                    })
                    .collect(),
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
