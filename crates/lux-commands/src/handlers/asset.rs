//! Asset registry commands (06 §5.1, §16.7). The bytes live in the `AssetStore` (persistence);
//! the registry entry is the undoable part. Removing a referenced asset is rejected (D1).

use lux_core::id::AssetId;
use lux_model::doc::asset::AssetRef;
use lux_model::{DirtyClass, DirtySet, Document};
use serde_json::Value;
use smallvec::smallvec;

use super::fail;
use super::util::{check_strings, ensure_new};
use crate::command::{AssetCommand, Command};
use crate::handler::{Applied, ApplyCx, Change, CmdError, CommandHandler, ValidationReason};
use crate::path::DocPath;
use crate::schema::any;
use crate::view;

/// Handler of [`Command::Asset`].
#[derive(Copy, Clone, Debug, Default)]
pub struct AssetHandler;

impl CommandHandler for AssetHandler {
    type Cmd = AssetCommand;

    fn apply(
        &self,
        doc: &mut Document,
        cmd: &AssetCommand,
        cx: &mut ApplyCx<'_>,
    ) -> Result<Applied, CmdError> {
        apply_asset(doc, cmd, cx).map_err(fail)
    }
}

fn asset_path(id: AssetId) -> DocPath {
    DocPath::root().key("assets").key(id.to_string())
}

fn dirt() -> DirtySet {
    DirtySet {
        classes: DirtyClass::ASSETS,
        ..DirtySet::default()
    }
}

fn mentions(v: &Value, needles: &[&str]) -> bool {
    match v {
        Value::String(s) => needles.iter().any(|n| s.contains(n)),
        Value::Array(a) => a.iter().any(|x| mentions(x, needles)),
        Value::Object(m) => m.values().any(|x| mentions(x, needles)),
        _ => false,
    }
}

/// Where the document references asset `a` (06 §16.7): node params naming its id, and user
/// node types named by its content hash (02 §5.1, SC-06-6). `None` if unreferenced.
fn referenced_by(doc: &Document, a: &AssetRef) -> Option<String> {
    let id = a.id.to_string();
    let hash = a.sha256.to_hex();
    let needles = [id.as_str(), hash.as_str()];
    for (gid, g) in &doc.graphs {
        for (nid, n) in &g.nodes {
            if n.ty.0.contains(hash.as_str())
                || n.params.values().any(|p| mentions(&p.0, &needles))
            {
                return Some(format!("node {nid} of graph {gid}"));
            }
        }
    }
    None
}

fn dangling(id: AssetId) -> ValidationReason {
    ValidationReason::DanglingId { id: id.cast() }
}

fn record_json(a: &AssetRef, cx: &ApplyCx<'_>) -> Result<(), ValidationReason> {
    check_strings(&view::to_json(a, &asset_path(a.id))?, cx)
}

fn apply_asset(
    doc: &mut Document,
    cmd: &AssetCommand,
    cx: &mut ApplyCx<'_>,
) -> Result<Applied, ValidationReason> {
    let mut a = Applied {
        dirty: dirt(),
        ..Applied::default()
    };
    match cmd {
        AssetCommand::Register { asset } => {
            let id = asset.id;
            ensure_new(doc, id)?;
            record_json(asset, cx)?;
            doc.assets.insert(id, (**asset).clone());
            a.inverse = smallvec![Command::Asset(AssetCommand::Remove { asset: id })];
            a.changes = smallvec![Change::Add {
                path: asset_path(id)
            }];
            a.touched.push(any(id));
        }
        AssetCommand::Remove { asset: id } => {
            let old = doc.assets.get(id).ok_or_else(|| dangling(*id))?;
            if let Some(user) = referenced_by(doc, old) {
                return Err(ValidationReason::Invariant {
                    message: format!("asset {id} is referenced by {user}"),
                });
            }
            let old = Box::new(old.clone());
            doc.assets.remove(id);
            a.inverse = smallvec![Command::Asset(AssetCommand::Register { asset: old })];
            a.changes = smallvec![Change::Remove {
                path: asset_path(*id)
            }];
            a.touched.push(any(*id));
        }
        AssetCommand::Relink { asset: id, to } => {
            if to.id != *id {
                return Err(ValidationReason::ReadOnly {
                    path: asset_path(*id).key("id"),
                });
            }
            record_json(to, cx)?;
            let slot = doc.assets.get_mut(id).ok_or_else(|| dangling(*id))?;
            let old = Box::new(std::mem::replace(slot, (**to).clone()));
            a.inverse = smallvec![Command::Asset(AssetCommand::Relink {
                asset: *id,
                to: old
            })];
            a.changes = smallvec![Change::Upsert {
                path: asset_path(*id)
            }];
            a.touched.push(any(*id));
        }
        AssetCommand::SetStorage { asset: id, storage } => {
            check_strings(&view::to_json(storage, &asset_path(*id))?, cx)?;
            let slot = doc.assets.get_mut(id).ok_or_else(|| dangling(*id))?;
            let old = std::mem::replace(&mut slot.storage, storage.clone());
            a.inverse = smallvec![Command::Asset(AssetCommand::SetStorage {
                asset: *id,
                storage: old
            })];
            a.changes = smallvec![Change::Upsert {
                path: asset_path(*id).key("storage")
            }];
            a.touched.push(any(*id));
        }
    }
    Ok(a)
}
