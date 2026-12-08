/**
 * "Presets ▾" in the node inspector header (07 §8.9): node presets of the
 * node's type (`nodePresets.ts` library) and single-node graph presets;
 * choosing one sends `apply_node_preset` / `recall_preset` (one undo entry).
 * "Save current as preset…" stores the node's stored values under a name;
 * "Delete" entries remove library presets. Hover preview (live recall into
 * the preview instance) needs M2's `live.set` on instance slots and is not
 * offered.
 *
 * Owner: panels agent.
 */

import { type ReactElement, useId, useRef, useState, useSyncExternalStore } from 'react';

import { Button } from '@/design';
import { type EntityId, type GraphTarget, type Json, type NodeDoc } from '@/model';
import { Dialog, MenuButton, type MenuItem, type ShellServices, useServices } from '@/shell';

import { useGraphRead } from '../graphContext';
import { sendGraphOp } from '../panels/editAccess';
import * as css from '../panels/graphPanels.css';
import { createNodePresetLibrary, type NodePresetEntry, type NodePresetLibrary } from '../panels/nodePresets';

export interface NodePresetsMenuProps {
  readonly target: GraphTarget;
  readonly node: NodeDoc;
  readonly graphId: EntityId;
  readonly readOnly: boolean;
}

const libraries = new WeakMap<ShellServices, NodePresetLibrary>();

/** The window's node preset library (prefs-backed). */
export function nodePresetLibraryFor(services: ShellServices): NodePresetLibrary {
  let lib = libraries.get(services);
  if (lib === undefined) {
    lib = createNodePresetLibrary(services.prefs);
    libraries.set(services, lib);
  }
  return lib;
}

function rec(v: Json | undefined): Readonly<Record<string, Json>> | null {
  if (typeof v !== 'object' || v === null || Array.isArray(v)) return null;
  return v as Readonly<Record<string, Json>>;
}

/** Sends `apply_node_preset` (inline targets: the node's params rewritten in one `set_subgraph`). */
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

export function NodePresetsMenu({ target, node, graphId, readOnly }: NodePresetsMenuProps): ReactElement {
  const services = useServices();
  const library = nodePresetLibraryFor(services);
  const presets = useSyncExternalStore(
    library.subscribe,
    () => library.list(node.ty),
    () => library.list(node.ty),
  );
  const graph = useGraphRead(target)?.graph ?? null;
  const [saving, setSaving] = useState(false);
  const nodeName = node.label ?? node.ty;

  const graphPresets = (graph?.presets ?? []).filter(
    (p) => p.scope.kind === 'nodes' && p.scope.nodes.length === 1 && p.scope.nodes[0] === node.id,
  );

  const items: MenuItem[] = [
    ...presets.map((p: NodePresetEntry): MenuItem => ({
      label: p.name,
      disabled: readOnly,
      onSelect: () => void applyNodePreset(services, target, node.id, p.values, `Apply preset ${p.name}`),
    })),
    ...graphPresets.map((p): MenuItem => ({
      label: `${p.name} (graph preset)`,
      disabled: readOnly || target.chain.length > 0,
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
      label: 'Save current as preset…',
      separatorBefore: presets.length + graphPresets.length > 0,
      onSelect: () => {
        setSaving(true);
      },
    },
    ...presets.map((p): MenuItem => ({
      label: `Delete “${p.name}”`,
      danger: true,
      separatorBefore: p === presets[0],
      onSelect: () => {
        library.remove(p.id);
      },
    })),
  ];

  return (
    <>
      <MenuButton label={`Presets of ${nodeName}`} items={items} size="compact">
        Presets ▾
      </MenuButton>
      {saving && (
        <SavePresetDialog
          defaultName={`${nodeName} ${String(presets.length + 1)}`}
          onClose={() => {
            setSaving(false);
          }}
          onSave={(name) => {
            library.save({ name, ty: node.ty, values: node.params });
            services.toasts.push({ severity: 'info', message: `Saved preset “${name}”.`, key: 'graph:preset-saved' });
            setSaving(false);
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
  const valid = name.trim() !== '';
  return (
    <Dialog
      title="Save node preset"
      description="Stores this node's current values under a name, for every node of the same type."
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
        onChange={(e) => {
          setName(e.target.value);
        }}
      />
    </Dialog>
  );
}
