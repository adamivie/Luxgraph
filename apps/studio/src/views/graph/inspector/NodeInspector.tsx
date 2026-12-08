/**
 * Node inspector (07 §8.7), contributed to the shell inspector panel for
 * `{k: 'node', id, graph}`: header (label field, type, category chip,
 * bypass toggle, "Presets ▾" (`NodePresetsMenu`), docs disclosure), the live
 * thumbnail at inspector width (fed by the node's tap while it is open), then
 * one `ParamRow` per descriptor param grouped by `InspectorSection`, then the
 * node's inputs with their resolved types and sources, then exposed params
 * for subgraph nodes. Param panels contributed for the node type
 * (`paramPanels.ts`, e.g. the WGSL code editor for `user.shader:` nodes after
 * M1c B1) render above the generic rows; until one exists, a shader node's
 * `source` is a multiline text row that sends `set_shader_source`.
 *
 * Multi-selection: common params of same-type nodes edit together (one
 * envelope); mixed types show a summary.
 *
 * Owner: panels agent.
 */

import { type ReactElement, useEffect, useId, useState } from 'react';

import { InspectorSection, Toggle } from '@/design';
import {
  CATEGORY_LABELS,
  type EntityId,
  type GraphDoc,
  type GraphTarget,
  type Json,
  type NodeDescriptor,
  type NodeDoc,
  type ParamDescriptor,
  portSignature,
  specShortName,
} from '@/model';
import { EmptyState, type InspectorProps, useServices } from '@/shell';

import { useCatalogue, useGraphDiagnostics, useGraphEditor, useGraphRead, useResolvedTypes } from '../graphContext';
import { accentStyle, categoryLook, UNKNOWN_LOOK } from '../panels/categoryLook';
import { sendEdits, sendGraphOp, useEditBlock } from '../panels/editAccess';
import * as css from '../panels/graphPanels.css';
import { NodeDiagnosticBadge } from '../panels/NodeDiagnosticBadge';
import { NodeThumbnail } from '../thumbnails/NodeThumbnail';
import { previewPort } from '../thumbnails/useNodeTaps';
import { NodePresetsMenu } from './NodePresetsMenu';
import { hiddenParams, panelsFor } from './paramPanels';
import { ParamRow } from './ParamRow';
import { TEXT_COMMIT_MS } from './paramWidgets';

/** Inspector thumbnail size (16:9 at the panel's content width). */
export const INSPECTOR_THUMB: readonly [number, number] = [288, 162];

const SHADER_PREFIX = 'user.shader:';

/** The target the inspector edits: the editor's when it shows the selection's graph, else the graph itself. */
function useInspectorTarget(graph: EntityId): { readonly target: GraphTarget; readonly readOnlyReason: string | null } {
  const editorTarget = useGraphEditor((s) => s.target);
  const readOnlyReason = useGraphEditor((s) => s.readOnlyReason);
  if (editorTarget?.root === graph) return { target: editorTarget, readOnlyReason };
  return { target: { root: graph, chain: [] }, readOnlyReason: null };
}

export function NodeInspector({ selection }: InspectorProps): ReactElement {
  const graphId = selection.k === 'node' ? selection.graph : selection.id;
  const { target, readOnlyReason } = useInspectorTarget(graphId);
  const read = useGraphRead(target);
  const catalogue = useCatalogue(target.root);
  const selected = useGraphEditor((s) => s.selection);
  const blocked = useEditBlock(readOnlyReason);
  const graph = read?.graph ?? null;
  const node = selection.k === 'node' ? graph?.nodes.get(selection.id) : undefined;

  if (graph === null || node === undefined) {
    return (
      <EmptyState title="Node not found" next="Select a node on the graph canvas.">
        The node was removed or its graph is no longer open.
      </EmptyState>
    );
  }

  // Multi-selection of the same graph: same-type nodes edit together, mixed types summarize.
  const others = [...selected.nodes].filter((id) => id !== node.id && graph.nodes.has(id));
  const mixed = others.some((id) => graph.nodes.get(id)?.ty !== node.ty);
  if (others.length > 0 && mixed) {
    const types = new Map<string, number>();
    for (const id of [node.id, ...others]) {
      const ty = graph.nodes.get(id)?.ty ?? '';
      types.set(ty, (types.get(ty) ?? 0) + 1);
    }
    return (
      <div className={css.inspector} aria-label="Node selection">
        <p className={css.summary}>
          {others.length + 1} nodes of {types.size} types selected. Select nodes of one type to edit their common params
          together.
        </p>
        <ul className={css.inputList}>
          {[...types].map(([ty, n]) => (
            <li key={ty} className={css.inputItem}>
              <span>{catalogue.get(ty)?.label ?? ty}</span>
              <span className={css.inputType}>× {n}</span>
            </li>
          ))}
        </ul>
      </div>
    );
  }

  return (
    <NodeInspectorBody
      target={target}
      graph={graph}
      node={node}
      descriptor={catalogue.get(node.ty)}
      alsoNodes={others}
      blocked={blocked}
    />
  );
}

interface BodyProps {
  readonly target: GraphTarget;
  readonly graph: GraphDoc;
  readonly node: NodeDoc;
  readonly descriptor: NodeDescriptor | undefined;
  readonly alsoNodes: readonly EntityId[];
  readonly blocked: string | null;
}

function NodeInspectorBody({ target, graph, node, descriptor, alsoNodes, blocked }: BodyProps): ReactElement {
  const services = useServices();
  const types = useResolvedTypes(target.root);
  const diagnostics = useGraphDiagnostics(target.root);
  const [docsOpen, setDocsOpen] = useState(false);
  const readOnly = blocked !== null;
  const look = descriptor === undefined ? UNKNOWN_LOOK : categoryLook(descriptor.category);
  const title = node.label ?? descriptor?.label ?? node.ty;
  const panels = panelsFor(node.ty);
  const hidden = hiddenParams(panels);
  const preview = target.chain.length === 0 ? previewPort(node.id, descriptor, types) : null;
  const nodeDiags = target.chain.length === 0 ? (diagnostics.byNode.get(node.id) ?? []) : [];
  const params = (descriptor?.params ?? []).filter((p) => !hidden.has(p.key));
  const live = params.filter((p) => p.modulatable);
  const structural = params.filter((p) => !p.modulatable);
  const shaderSource =
    node.ty.startsWith(SHADER_PREFIX) && !hidden.has('source') && !params.some((p) => p.key === 'source')
      ? node.params['source']
      : undefined;

  const row = (p: ParamDescriptor) => (
    <ParamRow
      key={p.key}
      target={target}
      node={node.id}
      param={p}
      stored={node.params[p.key]}
      driven={[...graph.edges.values()].some(
        (e) => e.to.node === node.id && e.to.port.dir === 'param' && e.to.port.key === p.key,
      )}
      exposedAs={graph.exposed.find((x) => x.targets.some((t) => t.node === node.id && t.param === p.key))?.key ?? null}
      readOnly={readOnly}
      alsoNodes={alsoNodes}
    />
  );

  return (
    <div className={css.inspector} aria-label={`${title} node`} data-node={node.id}>
      <header className={css.inspectorHeader} style={accentStyle(css.accentVar, look.color)}>
        <span className={css.categoryChip} aria-hidden="true">
          {look.glyph}
        </span>
        <div className={css.headerMain}>
          <LabelField
            value={node.label ?? ''}
            placeholder={descriptor?.label ?? node.ty}
            disabled={readOnly}
            onCommit={(label) =>
              void sendEdits(
                services,
                target,
                [{ kind: 'set_label', node: node.id, label: label === '' ? null : label }],
                'Rename node',
              )
            }
          />
          <span className={css.typeLine} title={node.ty}>
            {descriptor === undefined ? 'Unknown type' : CATEGORY_LABELS[descriptor.category]} · {node.ty}
          </span>
        </div>
        <div className={css.headerActions}>
          {nodeDiags.length > 0 && <NodeDiagnosticBadge nodeLabel={title} diagnostics={nodeDiags} />}
          <Toggle
            size="compact"
            pressed={node.bypass}
            disabled={readOnly}
            aria-label={`Bypass ${title}`}
            onPressedChange={(bypass) =>
              void sendEdits(
                services,
                target,
                [node.id, ...alsoNodes].map((id) => ({ kind: 'set_bypass' as const, node: id, bypass })),
                bypass ? 'Bypass node' : 'Enable node',
              )
            }
          >
            Bypass
          </Toggle>
          <NodePresetsMenu target={target} node={node} graphId={target.root} readOnly={readOnly} />
        </div>
      </header>
      {blocked !== null && <p className={css.summary}>{blocked}</p>}
      {alsoNodes.length > 0 && (
        <p className={css.summary}>Editing {alsoNodes.length + 1} nodes of this type together.</p>
      )}
      {descriptor !== undefined && descriptor.doc !== '' && (
        <>
          <button
            type="button"
            className={css.docsToggle}
            aria-expanded={docsOpen}
            onClick={() => {
              setDocsOpen(!docsOpen);
            }}
          >
            {docsOpen ? 'Hide docs' : 'Docs'}
          </button>
          {docsOpen && (
            <p className={css.docs}>
              {descriptor.doc}
              <br />
              <span className={css.typeLine}>{portSignature(descriptor)}</span>
            </p>
          )}
        </>
      )}
      {preview !== null && (
        <div className={css.thumbFrame}>
          <NodeThumbnail
            node={node.id}
            label={title}
            w={INSPECTOR_THUMB[0]}
            h={INSPECTOR_THUMB[1]}
            kind={preview.preview}
          />
        </div>
      )}
      {panels.map((p) => (
        <p.component key={p.id} target={target} node={node.id} readOnly={readOnly} />
      ))}
      {descriptor === undefined && (
        <p className={css.summary}>
          The engine does not know this node type, so its params cannot be shown. Stored values are kept.
        </p>
      )}
      {shaderSource !== undefined && (
        <InspectorSection id="graph.node.shader" title="Shader source">
          <ShaderSourceField
            target={target}
            node={node.id}
            value={typeof shaderSource === 'string' ? shaderSource : ''}
            disabled={readOnly}
          />
        </InspectorSection>
      )}
      {live.length > 0 && (
        <InspectorSection id="graph.node.params" title="Parameters">
          {live.map(row)}
        </InspectorSection>
      )}
      {structural.length > 0 && (
        <InspectorSection id="graph.node.structure" title="Structure">
          {structural.map(row)}
        </InspectorSection>
      )}
      {descriptor !== undefined && descriptor.inputs.length > 0 && (
        <InspectorSection id="graph.node.inputs" title="Inputs" defaultOpen={false}>
          <ul className={css.inputList}>
            {descriptor.inputs.map((input) => {
              const edge = [...graph.edges.values()].find(
                (e) => e.to.node === node.id && e.to.port.dir === 'in' && e.to.port.key === input.key,
              );
              const src = edge === undefined ? undefined : graph.nodes.get(edge.from.node);
              const resolved = target.chain.length === 0 ? types?.get(node.id, 'in', input.key)?.type : undefined;
              return (
                <li key={input.key} className={css.inputItem}>
                  <span>
                    {input.label}
                    {' ← '}
                    {src === undefined
                      ? input.required
                        ? 'not connected (required)'
                        : 'not connected'
                      : `${src.label ?? src.ty}.${edge?.from.port.key ?? ''}`}
                  </span>
                  <span className={css.inputType}>{resolved ?? specShortName(input.type)}</span>
                </li>
              );
            })}
          </ul>
        </InspectorSection>
      )}
      {node.subgraph !== null && <ExposedRows target={target} node={node} readOnly={readOnly} />}
    </div>
  );
}

/** Label field: commits on Enter / blur, Escape reverts. */
function LabelField({
  value,
  placeholder,
  disabled,
  onCommit,
}: {
  readonly value: string;
  readonly placeholder: string;
  readonly disabled: boolean;
  readonly onCommit: (label: string) => void;
}) {
  // null = not editing: the field shows the document value.
  const [draft, setDraft] = useState<string | null>(null);
  const commit = (): void => {
    if (draft === null) return;
    const next = draft.trim();
    setDraft(null);
    if (next !== value) onCommit(next);
  };
  return (
    <input
      className={css.labelInput}
      aria-label="Node label"
      value={draft ?? value}
      placeholder={placeholder}
      disabled={disabled}
      onChange={(e) => {
        setDraft(e.target.value);
      }}
      onBlur={commit}
      onKeyDown={(e) => {
        if (e.key === 'Enter') commit();
        else if (e.key === 'Escape') setDraft(null);
      }}
    />
  );
}

/** Shader source until the WGSL editor panel exists: debounced `set_shader_source`. */
function ShaderSourceField({
  target,
  node,
  value,
  disabled,
}: {
  readonly target: GraphTarget;
  readonly node: EntityId;
  readonly value: string;
  readonly disabled: boolean;
}) {
  const services = useServices();
  const id = useId();
  // Local text while editing; dropped once the document shows it (or it was sent unchanged).
  const [draft, setDraft] = useState<string | null>(null);
  const [dirty, setDirty] = useState(false);
  if (draft !== null && !dirty && draft === value) setDraft(null);
  const shown = draft ?? value;
  useEffect(() => {
    if (!dirty || draft === null) return;
    const t = setTimeout(() => {
      setDirty(false);
      if (draft === value) return;
      void sendGraphOp(
        services,
        target,
        { op: 'set_shader_source', graph: target.root, node, source: draft },
        (inner) => withParam(inner, node, 'source', draft),
        'Edit shader source',
      );
    }, TEXT_COMMIT_MS);
    return () => {
      clearTimeout(t);
    };
  }, [dirty, draft, value, services, target, node]);
  return (
    <>
      <label htmlFor={id} className={css.paramLabel}>
        WGSL with //! directives (reflected params appear as rows below)
      </label>
      <textarea
        id={id}
        className={css.textField}
        rows={Math.min(18, Math.max(6, shown.split('\n').length))}
        value={shown}
        disabled={disabled}
        spellCheck={false}
        onChange={(e) => {
          setDraft(e.target.value);
          setDirty(true);
        }}
      />
    </>
  );
}

function rec(v: Json | undefined): Readonly<Record<string, Json>> | null {
  if (typeof v !== 'object' || v === null || Array.isArray(v)) return null;
  return v as Readonly<Record<string, Json>>;
}

function withParam(
  graph: Readonly<Record<string, Json>>,
  node: EntityId,
  key: string,
  value: Json,
): Readonly<Record<string, Json>> {
  const nodes = rec(graph['nodes']) ?? {};
  const raw = rec(nodes[node]) ?? {};
  return { ...graph, nodes: { ...nodes, [node]: { ...raw, params: { ...(rec(raw['params']) ?? {}), [key]: value } } } };
}

/** Exposed params of a subgraph node, edited as params of the host (`set_param` on the host). */
function ExposedRows({
  target,
  node,
  readOnly,
}: {
  readonly target: GraphTarget;
  readonly node: NodeDoc;
  readonly readOnly: boolean;
}) {
  const sub = node.subgraph;
  const linkedTarget: GraphTarget | null = sub?.kind === 'linked' ? { root: sub.library, chain: [] } : null;
  const linked = useGraphRead(linkedTarget)?.graph ?? null;
  const inner = sub?.kind === 'inline' ? sub.graph : linked;
  const catalogue = useCatalogue(target.root);
  if (inner === null || inner.exposed.length === 0) return null;
  return (
    <InspectorSection id="graph.node.exposed" title="Exposed params">
      {inner.exposed.map((x) => {
        const first = x.targets[0];
        const innerNode = first === undefined ? undefined : inner.nodes.get(first.node);
        const d = innerNode === undefined ? undefined : catalogue.get(innerNode.ty);
        const p = d?.params.find((q) => q.key === first?.param);
        if (p === undefined) return null;
        const param: ParamDescriptor = { ...p, key: x.key, label: x.label || x.key };
        return (
          <ParamRow
            key={x.key}
            target={target}
            node={node.id}
            param={param}
            stored={node.params[x.key]}
            driven={false}
            exposedAs={null}
            readOnly={readOnly}
          />
        );
      })}
    </InspectorSection>
  );
}
