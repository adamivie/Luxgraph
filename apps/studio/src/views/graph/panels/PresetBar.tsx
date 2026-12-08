/**
 * Graph preset pads (07 §8.9): a row of clip-pad-style glass pads under the
 * graph, coloured by `GraphPreset.color`, ⚠ on presets that touch structural
 * params (02 §16.2). Click = `recall_preset` (edit mode, one undo entry);
 * "+" saves the current values (`save_preset`, scope chooser: exposed / all /
 * selected nodes); context menu: rename and recolour (`save_preset` with the
 * same id), delete (`delete_preset`). Show mode recall is live-only and
 * arrives with M2 morphing; here it is disabled with that reason.
 *
 * Inline subgraphs are not document graphs: their presets are listed but
 * recalled from the host, so the pads are disabled there with that reason.
 *
 * Owner: panels agent.
 */

import { type ReactElement, useId, useRef, useState } from 'react';

import { Button, ColorChip, parseColor, SegmentedControl, SwatchPicker, toHex, tokens } from '@/design';
import {
  type GraphDoc,
  type GraphPresetDoc,
  type GraphTarget,
  type Json,
  newUlid,
  type NodeCatalogue,
  type PresetScopeDoc,
} from '@/model';
import { Dialog, type MenuItem, useContextMenu, useServices } from '@/shell';

import { useCatalogue, useGraphEditor } from '../graphContext';
import { GRAPH_FEATURES, useGraphFeature } from '../graphFeatures';
import { sendGraphOp, useEditBlock } from './editAccess';
import * as css from './graphPanels.css';

export interface PresetBarProps {
  readonly target: GraphTarget;
  readonly graph: GraphDoc;
  readonly readOnly: boolean;
}

export const SHOW_RECALL_REASON = 'Show mode recalls presets live (morphing), which arrives with M2.';
/** Engines without `graph.at.v1` (M1c-C1 X1) cannot address an inline subgraph's presets. */
export const INLINE_PRESET_REASON = 'Presets of an inline subgraph are recalled from its host graph.';

/** Display colour of a preset pad (`color` is sRGB8; presets without one use the UI accent). */
export function presetColor(p: GraphPresetDoc): string {
  return p.color === null ? tokens.color.accent.ui : toHex([p.color[0] / 255, p.color[1] / 255, p.color[2] / 255]);
}

/** True when a preset sets a structural (non-modulatable) param (02 §16.2 ⚠). */
export function touchesStructural(p: GraphPresetDoc, graph: GraphDoc, catalogue: NodeCatalogue): boolean {
  return p.values.some((v) => {
    if (v.addr.kind !== 'node') return false;
    const { node, param } = v.addr;
    const ty = graph.nodes.get(node)?.ty;
    const d = ty === undefined ? undefined : catalogue.get(ty);
    return d?.params.find((x) => x.key === param)?.modulatable === false;
  });
}

function scopeJson(s: PresetScopeDoc): Json {
  switch (s.kind) {
    case 'exposed':
      return 'Exposed';
    case 'all_params':
      return 'AllParams';
    case 'nodes':
      return { Nodes: [...s.nodes] };
  }
}

function addrJson(v: GraphPresetDoc['values'][number]['addr']): Json {
  return v.kind === 'exposed' ? { Exposed: v.key } : { Node: { node: v.node, param: v.param } };
}

/** Wire JSON of a preset (`GraphPreset`, 02 §16). */
export function presetJson(p: GraphPresetDoc): Json {
  const out: Record<string, Json> = {
    id: p.id,
    name: p.name,
    scope: scopeJson(p.scope),
    values: p.values.map((v) => ({ addr: addrJson(v.addr), value: v.value })),
  };
  if (p.color !== null) out['color'] = [...p.color];
  return out;
}

function rgb8(hex: string): readonly [number, number, number] | null {
  let c: ReturnType<typeof parseColor>;
  try {
    c = parseColor(hex);
  } catch {
    return null;
  }
  return [Math.round(c.rgb[0] * 255), Math.round(c.rgb[1] * 255), Math.round(c.rgb[2] * 255)];
}

export function PresetBar({ target, graph, readOnly }: PresetBarProps): ReactElement {
  const services = useServices();
  const catalogue = useCatalogue(target.root);
  const showBlock = useEditBlock(null);
  const selection = useGraphEditor((s) => s.selection);
  const [editing, setEditing] = useState<{ readonly preset: GraphPresetDoc | null } | null>(null);
  const nativeAt = useGraphFeature(GRAPH_FEATURES.at);
  const inline = target.chain.length > 0 && !nativeAt;
  const recallBlock = showBlock !== null ? SHOW_RECALL_REASON : inline ? INLINE_PRESET_REASON : null;
  const editBlock = readOnly ? (showBlock ?? 'This graph is read-only.') : inline ? INLINE_PRESET_REASON : null;

  const save = (p: GraphPresetDoc, label: string): Promise<boolean> =>
    sendGraphOp(services, target, { op: 'save_preset', graph: target.root, preset: presetJson(p) }, (g) => g, label);

  return (
    <div className={css.presetBar} role="toolbar" aria-label="Graph presets">
      {graph.presets.map((p) => (
        <PresetPad
          key={p.id}
          preset={p}
          structural={touchesStructural(p, graph, catalogue)}
          recallBlock={recallBlock}
          editBlock={editBlock}
          onRecall={() =>
            void sendGraphOp(
              services,
              target,
              { op: 'recall_preset', graph: target.root, preset: p.id },
              (g) => g,
              `Recall ${p.name}`,
            )
          }
          onEdit={() => {
            setEditing({ preset: p });
          }}
          onDelete={() =>
            void sendGraphOp(
              services,
              target,
              { op: 'delete_preset', graph: target.root, preset: p.id },
              (g) => g,
              `Delete preset ${p.name}`,
            )
          }
        />
      ))}
      <Button
        className={css.presetAdd}
        iconOnly
        aria-label="Save current values as a preset"
        title={editBlock ?? 'Save current values as a preset'}
        disabled={editBlock !== null}
        onClick={() => {
          setEditing({ preset: null });
        }}
      >
        +
      </Button>
      {editing !== null && (
        <PresetDialog
          preset={editing.preset}
          index={graph.presets.length + 1}
          hasExposed={graph.exposed.length > 0}
          selected={[...selection.nodes].filter((n) => graph.nodes.has(n))}
          onClose={() => {
            setEditing(null);
          }}
          onSave={async (p) => {
            const ok = await save(p, editing.preset === null ? `Save preset ${p.name}` : `Edit preset ${p.name}`);
            if (ok) setEditing(null);
          }}
        />
      )}
    </div>
  );
}

function PresetPad({
  preset,
  structural,
  recallBlock,
  editBlock,
  onRecall,
  onEdit,
  onDelete,
}: {
  readonly preset: GraphPresetDoc;
  readonly structural: boolean;
  readonly recallBlock: string | null;
  readonly editBlock: string | null;
  readonly onRecall: () => void;
  readonly onEdit: () => void;
  readonly onDelete: () => void;
}) {
  const color = presetColor(preset);
  const menu = useContextMenu(`Preset ${preset.name}`, (): readonly MenuItem[] => [
    { label: 'Rename / recolour…', disabled: editBlock !== null, onSelect: onEdit },
    { label: 'Delete', danger: true, disabled: editBlock !== null, onSelect: onDelete },
  ]);
  return (
    <button
      type="button"
      className={css.presetPad}
      aria-label={`Recall preset ${preset.name}${structural ? ', changes structural params' : ''}`}
      title={recallBlock ?? (structural ? 'Recalling recompiles the graph (structural params)' : preset.name)}
      aria-disabled={recallBlock !== null || undefined}
      onClick={() => {
        if (recallBlock === null) onRecall();
      }}
      onContextMenu={menu.onContextMenu}
      onKeyDown={menu.onKeyDown}
    >
      <ColorChip color={color} size={12} />
      <span>{preset.name}</span>
      {structural && (
        <span className={css.presetWarn} aria-hidden="true">
          ⚠
        </span>
      )}
    </button>
  );
}

type ScopeChoice = 'exposed' | 'all_params' | 'nodes';

function PresetDialog({
  preset,
  index,
  hasExposed,
  selected,
  onClose,
  onSave,
}: {
  readonly preset: GraphPresetDoc | null;
  readonly index: number;
  readonly hasExposed: boolean;
  readonly selected: readonly string[];
  readonly onClose: () => void;
  readonly onSave: (p: GraphPresetDoc) => Promise<void>;
}) {
  const [name, setName] = useState(preset?.name ?? `Preset ${String(index)}`);
  const [color, setColor] = useState(preset === null ? (tokens.color.content[index % 24] ?? '') : presetColor(preset));
  const [scope, setScope] = useState<ScopeChoice>(
    hasExposed ? 'exposed' : selected.length > 0 ? 'nodes' : 'all_params',
  );
  const ref = useRef<HTMLInputElement | null>(null);
  const id = useId();
  const valid = name.trim() !== '' && (scope !== 'nodes' || selected.length > 0 || preset !== null);

  const submit = (): void => {
    if (!valid) return;
    const scopeDoc: PresetScopeDoc =
      preset !== null ? preset.scope : scope === 'nodes' ? { kind: 'nodes', nodes: selected } : { kind: scope };
    void onSave({
      id: preset?.id ?? newUlid(),
      name: name.trim(),
      scope: scopeDoc,
      // A new preset sends no values: the engine captures the current ones (02 §16.2).
      values: preset?.values ?? [],
      color: rgb8(color),
    });
  };

  return (
    <Dialog
      title={preset === null ? 'Save preset' : 'Edit preset'}
      description={preset === null ? 'Captures the current values of the chosen scope.' : undefined}
      onClose={onClose}
      initialFocus={ref}
      onSubmit={submit}
      footer={
        <div className={css.actions}>
          <Button onClick={onClose}>Cancel</Button>
          <Button disabled={!valid} onClick={submit}>
            Save
          </Button>
        </div>
      }
    >
      <div className={css.pickerBody}>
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
        {preset === null && (
          <SegmentedControl
            label="Scope"
            size="sm"
            value={scope}
            onChange={setScope}
            options={[
              { value: 'exposed', label: 'Exposed', disabled: !hasExposed },
              { value: 'all_params', label: 'All params' },
              { value: 'nodes', label: `Selected (${String(selected.length)})`, disabled: selected.length === 0 },
            ]}
          />
        )}
        <SwatchPicker label="Pad colour" value={color} onChange={setColor} />
      </div>
    </Dialog>
  );
}
