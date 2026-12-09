//! Schema publication (01 §10.2 "Schema source of truth"): JSON Schema of the protocol and
//! commands (`schema.get`, `GET /api/v1/schema`) and the TypeScript declarations generated
//! into `apps/studio/src/gen/proto.ts` (checked by the `generated` test).
//!
//! One list of types ([`for_each_type!`]) feeds both generators, so TS and JSON Schema never
//! disagree about which types exist.

use std::sync::OnceLock;

use schemars::SchemaGenerator;
use serde_json::{Map, Value, json};

use crate::proto::SchemaPart;

/// Calls `$m!(path::Type)` for every exported protocol type.
macro_rules! for_each_type {
    ($m:ident) => {
        // wire mirrors (commands, patches, envelopes)
        $m!(crate::wire::ClientKind);
        $m!(crate::wire::Severity);
        $m!(crate::wire::Diagnostic);
        $m!(crate::wire::SourceSpan);
        $m!(crate::wire::Origin);
        $m!(crate::wire::PatchOrigin);
        $m!(crate::wire::PatchOp);
        $m!(crate::wire::DocPatch);
        $m!(crate::wire::SetProperty);
        $m!(crate::wire::Command);
        $m!(crate::wire::UndoPolicy);
        $m!(crate::wire::GroupRef);
        $m!(crate::wire::CommandEnvelope);
        $m!(crate::wire::ApplyResult);
        $m!(crate::wire::UndoScope);
        $m!(crate::wire::HistoryItem);
        $m!(crate::wire::GestureBegin);
        $m!(crate::wire::GestureBeginResult);
        $m!(crate::wire::GestureEnd);
        $m!(crate::wire::TxnAbortReport);
        $m!(crate::wire::SaveFormat);
        $m!(crate::wire::OpenOpts);
        $m!(crate::wire::SaveOpts);
        $m!(crate::wire::Duration);
        $m!(crate::wire::SaveReport);
        $m!(crate::wire::RecoveryChoice);
        // errors and auth
        $m!(crate::error::LuxError);
        $m!(crate::error::ConflictDetail);
        $m!(crate::auth::Role);
        $m!(crate::stream::StreamKind);
        $m!(crate::stream::pixels::PixelFormat);
        $m!(crate::stream::pixels::PixelTap);
        $m!(crate::stream::pixels::PixelEncoding);
        // protocol
        $m!(crate::proto::ProtocolVersion);
        $m!(crate::proto::ClientInfo);
        $m!(crate::proto::HelloAuth);
        $m!(crate::proto::ResumeRequest);
        $m!(crate::proto::HelloParams);
        $m!(crate::proto::ResumeOutcome);
        $m!(crate::proto::ServerInfo);
        $m!(crate::proto::RateLimits);
        $m!(crate::proto::Limits);
        $m!(crate::proto::HelloResult);
        $m!(crate::proto::SafeModeReason);
        $m!(crate::proto::EngineStatus);
        $m!(crate::proto::Health);
        $m!(crate::proto::HealthStatus);
        $m!(crate::proto::Topic);
        $m!(crate::proto::SessionMode);
        $m!(crate::proto::SessionSetParams);
        $m!(crate::proto::PingParams);
        $m!(crate::proto::PingResult);
        $m!(crate::proto::SchemaParams);
        $m!(crate::proto::SchemaPart);
        $m!(crate::proto::SubFilter);
        $m!(crate::proto::SubAddParams);
        $m!(crate::proto::SubRef);
        $m!(crate::proto::DocSnapshotParams);
        $m!(crate::proto::DocSnapshotResult);
        $m!(crate::proto::DocGetParams);
        $m!(crate::proto::DocGetResult);
        $m!(crate::proto::PredicateOp);
        $m!(crate::proto::Predicate);
        $m!(crate::proto::Query);
        $m!(crate::proto::DocQueryParams);
        $m!(crate::proto::QueryItem);
        $m!(crate::proto::QueryResult);
        $m!(crate::proto::ValidateParams);
        $m!(crate::proto::ValidateResult);
        $m!(crate::proto::UndoParams);
        $m!(crate::proto::UndoResult);
        $m!(crate::proto::HistoryListParams);
        $m!(crate::proto::HistoryJumpParams);
        $m!(crate::proto::HistoryChangedMsg);
        $m!(crate::proto::TxnBeginParams);
        $m!(crate::proto::TxnRef);
        $m!(crate::proto::TxnCommitResult);
        $m!(crate::proto::GestureEndResult);
        $m!(crate::proto::GesturePreemptedMsg);
        $m!(crate::proto::TrackSessionMsg);
        $m!(crate::proto::ClipLaunchParams);
        $m!(crate::proto::ClipStopParams);
        $m!(crate::proto::ClipLaunchResult);
        $m!(crate::proto::LiveSetItem);
        $m!(crate::proto::LiveSetParams);
        $m!(crate::proto::LiveReleaseParams);
        $m!(crate::proto::LivePathParams);
        $m!(crate::proto::LiveCaptureParams);
        $m!(crate::proto::OnOffParams);
        $m!(crate::proto::DimParams);
        $m!(crate::proto::TransportSnap);
        $m!(crate::proto::LiveStateMsg);
        $m!(crate::proto::MeterLevels);
        $m!(crate::proto::StripMeterMsg);
        $m!(crate::proto::MetersMsg);
        $m!(crate::proto::PsuMeterMsg);
        $m!(crate::proto::HealthIssue);
        $m!(crate::proto::RenderBackendKind);
        $m!(crate::proto::RenderBackendInfo);
        $m!(crate::proto::SlotInfo);
        $m!(crate::proto::CtlSlotsMsg);
        $m!(crate::proto::StageLayout);
        $m!(crate::proto::KernelInfo);
        $m!(crate::proto::TelemetryInstance);
        $m!(crate::proto::TelemetryLayout);
        $m!(crate::proto::DiagMsg);
        $m!(crate::proto::DocResetMsg);
        $m!(crate::proto::ClientErrorMsg);
        $m!(crate::proto::StreamClosedReason);
        $m!(crate::proto::StreamClosedMsg);
        $m!(crate::proto::TelemetryFramesParams);
        $m!(crate::proto::TelemetryNodeOrigin);
        $m!(crate::proto::GraphTypesParams);
        $m!(crate::proto::PortTypeInfo);
        $m!(crate::proto::GraphTypesResult);
        $m!(crate::proto::GraphDiagnosticsParams);
        $m!(crate::proto::GraphQuickFix);
        $m!(crate::proto::GraphDiagnosticInfo);
        $m!(crate::proto::GraphDiagnosticsResult);
        $m!(crate::proto::GraphNodeTypesParams);
        $m!(crate::proto::GraphNodeTypesResult);
        $m!(crate::proto::ShaderReflectParams);
        $m!(crate::proto::ShaderReflectResult);
        $m!(crate::proto::ShaderEnableParams);
        $m!(crate::proto::ShaderEnableResult);
        $m!(crate::proto::ShaderStatusParams);
        $m!(crate::proto::ShaderStatusResult);
        $m!(crate::proto::GpuRetryResult);
        $m!(crate::proto::PixelGeometryParams);
        $m!(crate::proto::ParamsListParams);
        $m!(crate::proto::StreamOpenParams);
        $m!(crate::proto::PixelsStreamParams);
        $m!(crate::proto::NodeTapPreview);
        $m!(crate::proto::NodeTapParams);
        $m!(crate::proto::ValuesStreamParams);
        $m!(crate::proto::StreamOpenResult);
        $m!(crate::proto::StreamUpdateParams);
        $m!(crate::proto::StreamCloseParams);
        $m!(crate::proto::ProjectNewParams);
        $m!(crate::proto::ProjectOpenParams);
        $m!(crate::proto::ProjectSaveParams);
        $m!(crate::proto::ProjectSaveAsParams);
        $m!(crate::proto::ProjectRecoverParams);
        $m!(crate::proto::UploadBeginParams);
        $m!(crate::proto::UploadBeginResult);
        $m!(crate::proto::UploadEndParams);
        $m!(crate::proto::UploadEndResult);
        $m!(crate::proto::ParamPutBody);
        $m!(crate::proto::ParamWriteMode);
        $m!(crate::proto::PairRequest);
        $m!(crate::proto::PairLocalRequest);
        $m!(crate::proto::PairResult);
        $m!(crate::proto::PairingStartParams);
        $m!(crate::proto::PairingStartResult);
        $m!(crate::proto::DeviceHealthState);
        $m!(crate::proto::DeviceHealthReason);
        $m!(crate::proto::DeviceHealthInfo);
        $m!(crate::proto::DevicesMsg);
        $m!(crate::proto::RecentProject);
        $m!(crate::proto::ProjectListRecentResult);
        $m!(crate::proto::RpcErrorObject);
        // patch mode (M1e: 07 R10, 09 C.3 / R18, 09 C.5)
        $m!(crate::patch::TestPattern);
        $m!(crate::patch::TestPatternParams);
        $m!(crate::patch::IdentifyTarget);
        $m!(crate::patch::IdentifyParams);
        $m!(crate::patch::ActiveOverlay);
        $m!(crate::patch::PatchLookupParams);
        $m!(crate::patch::AddrPartInfo);
        $m!(crate::patch::PixelAddrInfo);
        $m!(crate::patch::PatchLookupResult);
        $m!(crate::patch::PatchFindParams);
        $m!(crate::patch::PatchFindResult);
        $m!(crate::patch::PatchSummaryParams);
        $m!(crate::patch::PortSummaryInfo);
        $m!(crate::patch::UniverseUseInfo);
        $m!(crate::patch::ControllerSummaryInfo);
        $m!(crate::patch::PatchSummaryResult);
        $m!(crate::patch::PatchFixInfo);
        $m!(crate::patch::GuardrailInfo);
        $m!(crate::patch::PatchGuardrailsResult);
        $m!(crate::patch::PatchFixParams);
        // M1c additions (docs/dev/M1c-frontend.md §5)
        $m!(crate::patch::RunStatus);
        $m!(crate::patch::RunKind);
        $m!(crate::patch::RunStartInfo);
        $m!(crate::patch::RunSummaryInfo);
        $m!(crate::patch::UniverseSpanInfo);
        $m!(crate::patch::WireByteParams);
        $m!(crate::patch::SeenColor);
        $m!(crate::patch::ColorOrderApplyParams);
        $m!(crate::proto::ShowLockInfo);
        $m!(crate::proto::SysConfigSetParams);
        $m!(crate::proto::PresenceSetParams);
        $m!(crate::proto::PresenceEntry);
        $m!(crate::proto::PresenceMsg);
        $m!(crate::stage::StageEmittersParams);
        $m!(crate::stage::StageEmitterKind);
        $m!(crate::stage::StageEmitterInfo);
        $m!(crate::stage::StageEmittersResult);
        $m!(crate::stage::SelectionResolveParams);
        $m!(crate::stage::SelectionErrorInfo);
        $m!(crate::stage::SelectionResolved);
        $m!(crate::stage::SelectionRejected);
        $m!(crate::stage::SelectionResolveResult);
        $m!(crate::stage::CanvasInfo);
        $m!(crate::stage::StageCanvasesResult);
        $m!(crate::stage::BufferMapTarget);
        $m!(crate::stage::BufferMapParams);
        $m!(crate::stage::StageExportPointsResult);
    };
}

/// Header of every generated TS file.
pub const TS_HEADER: &str = "// @generated by `cargo test -p lux-api --test generated` (LUX_UPDATE_GEN=1 to rewrite).\n// Do not edit: the Rust types in `lux-api` are the source of truth (01 §10.2).\n";

/// The TypeScript declarations of the protocol (`proto.ts`).
///
/// # Errors
/// The exporter's message if a type cannot be represented.
pub fn typescript() -> Result<String, String> {
    let mut types = specta::Types::default();
    macro_rules! reg {
        ($t:ty) => {
            types = types.register::<$t>();
        };
    }
    for_each_type!(reg);
    specta_typescript::Typescript::default()
        .header(TS_HEADER)
        .export(&types, specta_serde::Format)
        .map_err(|e| e.to_string())
}

fn build(part: Option<SchemaPart>) -> Value {
    let mut gen_ = SchemaGenerator::default();
    let mut methods = Map::new();
    macro_rules! reg {
        ($t:ty) => {
            let _ = gen_.subschema_for::<$t>();
        };
    }
    let proto_defs = {
        for_each_type!(reg);
        gen_.take_definitions(true)
    };
    let pick = |names: &[&str]| -> Map<String, Value> {
        proto_defs
            .iter()
            .filter(|(k, _)| names.is_empty() || names.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    };
    for (m, p, r) in METHODS {
        methods.insert(
            (*m).to_owned(),
            json!({ "params": p.map(|p| json!({ "$ref": format!("#/$defs/{p}") })),
                    "result": r.map(|r| json!({ "$ref": format!("#/$defs/{r}") })) }),
        );
    }
    let document = || {
        let mut docs = Map::new();
        for f in lux_model::json_schema::file_schemas() {
            docs.insert(f.kind.to_owned(), f.schema.to_value());
        }
        Value::Object(docs)
    };
    match part {
        Some(SchemaPart::Commands) => json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "LuxGraph commands",
            "$ref": "#/$defs/CommandEnvelope",
            "$defs": pick(&[]),
        }),
        Some(SchemaPart::Document) => json!({
            "title": "LuxGraph document files",
            "files": document(),
        }),
        Some(SchemaPart::Proto) | None => json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "LuxGraph protocol v1",
            "methods": methods,
            "$defs": pick(&[]),
        }),
    }
}

/// `(method, params type, result type)` for the methods with a typed shape.
const METHODS: &[(&str, Option<&str>, Option<&str>)] = &[
    ("session.hello", Some("HelloParams"), Some("HelloResult")),
    ("session.set", Some("SessionSetParams"), None),
    ("sys.ping", Some("PingParams"), Some("PingResult")),
    ("sys.status", None, Some("EngineStatus")),
    ("schema.get", Some("SchemaParams"), None),
    ("sub.add", Some("SubAddParams"), Some("SubRef")),
    ("sub.remove", Some("SubRef"), None),
    (
        "doc.snapshot",
        Some("DocSnapshotParams"),
        Some("DocSnapshotResult"),
    ),
    ("doc.get", Some("DocGetParams"), Some("DocGetResult")),
    ("doc.query", Some("DocQueryParams"), Some("QueryResult")),
    ("cmd.apply", Some("CommandEnvelope"), Some("ApplyResult")),
    (
        "cmd.validate",
        Some("ValidateParams"),
        Some("ValidateResult"),
    ),
    ("undo", Some("UndoParams"), Some("UndoResult")),
    ("redo", None, Some("UndoResult")),
    ("history.list", Some("HistoryListParams"), None),
    ("history.jump", Some("HistoryJumpParams"), None),
    ("txn.begin", Some("TxnBeginParams"), Some("TxnRef")),
    ("txn.commit", Some("TxnRef"), Some("TxnCommitResult")),
    ("txn.abort", Some("TxnRef"), Some("TxnAbortReport")),
    (
        "gesture.begin",
        Some("GestureBegin"),
        Some("GestureBeginResult"),
    ),
    ("gesture.update", Some("LiveSetItem"), None),
    ("gesture.end", Some("GestureEnd"), Some("GestureEndResult")),
    (
        "clip.launch",
        Some("ClipLaunchParams"),
        Some("ClipLaunchResult"),
    ),
    (
        "clip.stop",
        Some("ClipStopParams"),
        Some("ClipLaunchResult"),
    ),
    ("live.set", Some("LiveSetParams"), None),
    ("live.release", Some("LiveReleaseParams"), None),
    ("live.trigger", Some("LivePathParams"), None),
    ("live.capture", Some("LiveCaptureParams"), None),
    ("output.blackout", Some("OnOffParams"), None),
    ("output.freeze", Some("OnOffParams"), None),
    ("output.dim", Some("DimParams"), None),
    ("output.test_pattern", Some("TestPatternParams"), None),
    ("output.identify", Some("IdentifyParams"), None),
    (
        "patch.lookup",
        Some("PatchLookupParams"),
        Some("PatchLookupResult"),
    ),
    (
        "patch.find",
        Some("PatchFindParams"),
        Some("PatchFindResult"),
    ),
    (
        "patch.summary",
        Some("PatchSummaryParams"),
        Some("PatchSummaryResult"),
    ),
    ("patch.guardrails", None, Some("PatchGuardrailsResult")),
    ("patch.fix", Some("PatchFixParams"), Some("ApplyResult")),
    ("output.wire_byte", Some("WireByteParams"), None),
    (
        "output.color_order.apply",
        Some("ColorOrderApplyParams"),
        Some("ApplyResult"),
    ),
    ("sys.config.set", Some("SysConfigSetParams"), None),
    ("presence.set", Some("PresenceSetParams"), None),
    (
        "stage.emitters",
        Some("StageEmittersParams"),
        Some("StageEmittersResult"),
    ),
    (
        "stage.selection.resolve",
        Some("SelectionResolveParams"),
        Some("SelectionResolveResult"),
    ),
    ("stage.canvases", None, Some("StageCanvasesResult")),
    ("stage.buffer_map", Some("BufferMapParams"), None),
    ("stage.export_points", None, Some("StageExportPointsResult")),
    (
        "graph.types",
        Some("GraphTypesParams"),
        Some("GraphTypesResult"),
    ),
    (
        "graph.diagnostics",
        Some("GraphDiagnosticsParams"),
        Some("GraphDiagnosticsResult"),
    ),
    (
        "graph.node_types",
        Some("GraphNodeTypesParams"),
        Some("GraphNodeTypesResult"),
    ),
    (
        "shader.reflect",
        Some("ShaderReflectParams"),
        Some("ShaderReflectResult"),
    ),
    (
        "shader.enable",
        Some("ShaderEnableParams"),
        Some("ShaderEnableResult"),
    ),
    (
        "shader.status",
        Some("ShaderStatusParams"),
        Some("ShaderStatusResult"),
    ),
    ("engine.gpu_retry", None, Some("GpuRetryResult")),
    ("stage.pixel_geometry", Some("PixelGeometryParams"), None),
    ("stage.layout", None, Some("StageLayout")),
    ("telemetry.layout", None, Some("TelemetryLayout")),
    ("ctl.slots", None, Some("CtlSlotsMsg")),
    ("params.list", Some("ParamsListParams"), None),
    (
        "stream.open",
        Some("StreamOpenParams"),
        Some("StreamOpenResult"),
    ),
    ("stream.update", Some("StreamUpdateParams"), None),
    ("stream.close", Some("StreamCloseParams"), None),
    ("project.new", Some("ProjectNewParams"), None),
    ("project.open", Some("ProjectOpenParams"), None),
    (
        "project.save",
        Some("ProjectSaveParams"),
        Some("SaveReport"),
    ),
    (
        "project.save_as",
        Some("ProjectSaveAsParams"),
        Some("SaveReport"),
    ),
    ("project.recover", Some("ProjectRecoverParams"), None),
    (
        "asset.upload.begin",
        Some("UploadBeginParams"),
        Some("UploadBeginResult"),
    ),
    (
        "asset.upload.end",
        Some("UploadEndParams"),
        Some("UploadEndResult"),
    ),
];

/// The JSON Schema of `part` (cached).
#[must_use]
pub fn json_schema(part: Option<SchemaPart>) -> Value {
    static PROTO: OnceLock<Value> = OnceLock::new();
    static COMMANDS: OnceLock<Value> = OnceLock::new();
    static DOCUMENT: OnceLock<Value> = OnceLock::new();
    let cell = match part {
        Some(SchemaPart::Commands) => &COMMANDS,
        Some(SchemaPart::Document) => &DOCUMENT,
        Some(SchemaPart::Proto) | None => &PROTO,
    };
    cell.get_or_init(|| build(part)).clone()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn schemas_reference_existing_defs() {
        let s = json_schema(None);
        let defs = s["$defs"].as_object().unwrap();
        for k in [
            "HelloParams",
            "CommandEnvelope",
            "LuxError",
            "EngineStatus",
            "DocPatch",
        ] {
            assert!(defs.contains_key(k), "missing {k}");
        }
        for (m, v) in s["methods"].as_object().unwrap() {
            for side in ["params", "result"] {
                if let Some(r) = v[side]["$ref"].as_str() {
                    let name = r.trim_start_matches("#/$defs/");
                    assert!(defs.contains_key(name), "{m}.{side} -> {name}");
                }
            }
        }
        assert_eq!(
            json_schema(Some(SchemaPart::Commands))["$ref"],
            "#/$defs/CommandEnvelope"
        );
        assert!(
            json_schema(Some(SchemaPart::Document))["files"]
                .as_object()
                .unwrap()
                .len()
                >= 4
        );
    }

    #[test]
    fn typescript_exports() {
        let ts = typescript().unwrap();
        assert!(ts.starts_with("// @generated"));
        for t in [
            "HelloParams",
            "CommandEnvelope",
            "DocPatch",
            "LuxError",
            "PixelFormat",
        ] {
            assert!(ts.contains(&format!("export type {t} ")), "missing {t}");
        }
    }
}
