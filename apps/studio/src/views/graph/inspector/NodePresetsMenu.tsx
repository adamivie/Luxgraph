/**
 * "Presets ▾" in the node inspector header (07 §8.9): node presets of the
 * node's type and single-node graph presets; choosing one sends
 * `apply_node_preset` / `recall_preset` (one undo entry).
 *
 * The node presets are the project's library, `/project/node_presets`
 * (M1c-C1 X4, feature `node_presets.v1`): "Save current as preset…" sends
 * `save_node_preset` with the node's stored values, "Delete" sends
 * `delete_node_preset`, each one undo entry, and every Studio on the show
 * sees them. Against an engine without the feature the pre-C1 prefs library
 * is listed read-only. Hover preview (live recall into the preview instance)
 * needs M2's `live.set` on instance slots and is not offered.
 *
 * Owner: nodeeditor agent (M1c-C1; panels agent in B2).
 */

import { type ReactElement, useId, useRef, useState, useSyncExternalStore } from 'react';

import { Button } from '@/design';
import {
  deleteNodePresetCommand,
  type EntityId,
  type GraphTarget,
  type Json,
  newUlid,
  type NodeDoc,
  type NodePresetDoc,
  saveNodePresetCommand,
} from '@/model';
import { Dialog, MenuButton, type MenuItem, type ShellServices, useServices } from '@/shell';

import { useGraphRead } from '../graphContext';
import { GRAPH_FEATURES, useGraphFeature } from '../graphFeatures';
import { sendCommands, sendGraphOp } from '../panels/editAccess';
import * as css from '../panels/graphPanels.css';
import { type NodePresetSource, nodePresetSourceFor, presetNameError } from '../panels/nodePresets';

export interface NodePresetsMenuProps {
  readonly target: GraphTarget;
  readonly node: NodeDoc;
  readonly graphId: EntityId;
  readonly readOnly: boolean;
}

/** Shown on the save item against an engine without `node_presets.v1`. */
export const NO_PRESET_STORE_REASON = 'This engine keeps no node presets in the project: update it to save presets.';

/** The window's node presets (the document library, or the read-only prefs library on older engines). */
export function nodePresetLibraryFor(services: ShellServices): NodePresetSource {
  return nodePresetSourceFor(services);
}

function rec(v: Json | undefined): Readonly<Record<string, Json>> | null {
  if (typeof v !== 'object' || v === null || Array.isArray(v)) return null;
  return v as Readonly<Record<string, Json>>;
}

/** Sends `apply_node_preset` (inline targets: `at`, or one `set_subgraph` rewrite on older engines). */
export function applyNodePreset(
  services: ShellServices,
  target: GraphTarget,
  node: EntityId,
  values: Readonly<Record<string, Json | null>>,
  label: string,
): Promise<boolean> {
  return sendGraphOp(
    services,
    target,
    { op: 'apply_node_preset', graph: target.root, node, values },
    (inner) => {
      const nodes = rec(inner['nodes']) ?? {};
      const raw = rec(nodes[node]) ?? {};
      // Preset values replace stored ones; a null value restores the default (drops the stored value).
      const merged: Readonly<Record<string, Json | null>> = { ...(rec(raw['params']) ?? {}), ...values };
      const params = Object.fromEntries(Object.entries(merged).filter((e): e is [string, Json] => e[1] !== null));
      return { ...inner, nodes: { ...nodes, [node]: { ...raw, params } } };
    },
    label,
  );
}

/** Saves a node's stored values as a project preset (one undo entry). */
export function saveNodePreset(services: ShellServices, node: NodeDoc, name: string): Promise<boolean> {
  const preset: NodePresetDoc = { id: newUlid(), ty: node.ty, name: name.trim(), tags: [], values: { ...node.params } };
  return sendCommands(services, [saveNodePresetCommand(preset)], `Save preset “${preset.name}”`);
}

export function NodePresetsMenu({ target, node, graphId, readOnly }: NodePresetsMenuProps): ReactElement {
  const services = useServices();
  const library = nodePresetLibraryFor(services);
  const presets = useSyncExternalStore(
    library.subscribe,
    () => library.list(node.ty),
    () => library.list(node.ty),
  );
  const stored = useGraphFeature(GRAPH_FEATURES.nodePresets);
  const nativeAt = useGraphFeature(GRAPH_FEATURES.at);
  const graph = useGraphRead(target)?.graph ?? null;
  const [saving, setSaving] = useState(false);
  const nodeName = node.label ?? node.ty;

  const graphPresets = (graph?.presets ?? []).filter(
    (p) => p.scope.kind === 'nodes' && p.scope.nodes.length === 1 && p.scope.nodes[0] === node.id,
  );

  const items: MenuItem[] = [
    ...presets.map((p): MenuItem => ({
      label: p.name,
      disabled: readOnly,
      onSelect: () => void applyNodePreset(services, target, node.id, p.values, `Apply preset ${p.name}`),
    })),
    ...graphPresets.map((p): MenuItem => ({
      label: `${p.name} (graph preset)`,
      disabled: readOnly || (target.chain.length > 0 && !nativeAt),
      onSelect: () =>
        void sendGraphOp(
          services,
          target,
          { op: 'recall_preset', graph: graphId, preset: p.id },
          (inner) => inner,
          `Recall ${p.name}`,
        ),
    })),
    {
      label: stored ? 'Save current as preset…' : 'Save current as preset… (needs a newer engine)',
      disabled: readOnly || !stored,
      separatorBefore: presets.length + graphPresets.length > 0,
      onSelect: () => {
        setSaving(true);
      },
    },
    ...(stored
      ? presets.map((p): MenuItem => ({
          label: `Delete “${p.name}”`,
          danger: true,
          disabled: readOnly,
          separatorBefore: p === presets[0],
          onSelect: () => {
            void sendCommands(services, [deleteNodePresetCommand(p.id)], `Delete preset “${p.name}”`);
          },
        }))
      : []),
  ];

  return (
    <>
      <MenuButton
        label={`Presets of ${nodeName}`}
        items={items}
        size="compact"
        {...(stored ? {} : { title: NO_PRESET_STORE_REASON })}
      >
        Presets ▾
      </MenuButton>
      {saving && (
        <SavePresetDialog
          defaultName={`${nodeName} ${String(presets.length + 1)}`}
          onClose={() => {
            setSaving(false);
          }}
          onSave={(name) => {
            setSaving(false);
            void saveNodePreset(services, node, name).then((ok) => {
              if (ok)
                services.toasts.push({
                  severity: 'info',
                  message: `Saved preset “${name.trim()}” to the project.`,
                  key: 'graph:preset-saved',
                });
            });
          }}
        />
      )}
    </>
  );
}

function SavePresetDialog({
  defaultName,
  onClose,
  onSave,
}: {
  readonly defaultName: string;
  readonly onClose: () => void;
  readonly onSave: (name: string) => void;
}) {
  const [name, setName] = useState(defaultName);
  const ref = useRef<HTMLInputElement | null>(null);
  const id = useId();
  const errorId = useId();
  const error = presetNameError(name);
  const valid = error === null;
  return (
    <Dialog
      title="Save node preset"
      description="Stores this node's current values in the project, for every node of the same type."
      onClose={onClose}
      initialFocus={ref}
      onSubmit={() => {
        if (valid) onSave(name.trim());
      }}
      footer={
        <div className={css.actions}>
          <Button onClick={onClose}>Cancel</Button>
          <Button
            disabled={!valid}
            onClick={() => {
              onSave(name.trim());
            }}
          >
            Save
          </Button>
        </div>
      }
    >
      <label htmlFor={id} className={css.paramLabel}>
        Name
      </label>
      <input
        id={id}
        ref={ref}
        className={css.textField}
        value={name}
        aria-invalid={!valid}
        aria-describedby={valid ? undefined : errorId}
        onChange={(e) => {
          setName(e.target.value);
        }}
      />
      {!valid && (
        <p id={errorId} className={css.summary} role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}
