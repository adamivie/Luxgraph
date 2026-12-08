/**
 * Inspectors for the stage organisation entities (03 §6): assembly
 * (transform, lock, children), group (members, buffer style, tags), subprop
 * (nodes as ranges/strands/strings, buffer), scenery (kind, opacity, lock),
 * shared view (camera, hidden emitters) and saved selection (expression).
 *
 * Owner: stage agent.
 */

import { type ReactNode, useMemo } from 'react';

import { Button } from '@/design';
import {
  type Assembly,
  type Group,
  type GroupBufferStyle,
  type Json,
  type NamedSelection,
  parseSelectionExpr,
  renderSelection,
  type Scenery,
  type StageDoc,
  type SubProp,
  tagIndex,
  type Transform3,
  type View,
} from '@/model';
import { type SelRef, useServices } from '@/shell';

import { BufferMapView } from './BufferMapView';
import { CheckRow, CommitInput, NumberRow, Row, Section, SelectRow, TagsRow, TextRow, Vec3Row } from './controls';
import { formatRanges, parseRanges } from './PropInspector';
import { SelectionBuilder } from './SelectionBuilder';
import * as css from './stage.css';
import { useStageDoc, useViewportBus } from './stageContext';
import { applyStage, esc, setStage, type StageGesture } from './stageEdits';
import { eulerToQuat, quatToEuler } from './xform';

export interface OrgInspectorProps {
  readonly selection: SelRef;
}

export function OrgInspector({ selection }: OrgInspectorProps) {
  const doc = useStageDoc();
  const id = selection.id;
  let body: ReactNode = null;
  switch (selection.k) {
    case 'assembly': {
      const a = doc.assemblies[id];
      if (a !== undefined) body = <AssemblyInspector a={a} doc={doc} />;
      break;
    }
    case 'group': {
      const g = doc.groups[id];
      if (g !== undefined) body = <GroupInspector g={g} doc={doc} />;
      break;
    }
    case 'subprop': {
      const s = doc.subprops[id];
      if (s !== undefined) body = <SubPropInspector s={s} doc={doc} />;
      break;
    }
    case 'scenery': {
      const s = doc.scenery[id];
      if (s !== undefined) body = <SceneryInspector s={s} />;
      break;
    }
    case 'view': {
      const v = doc.views[id];
      if (v !== undefined) body = <ViewInspector v={v} />;
      break;
    }
    case 'selection': {
      const s = doc.selections[id];
      if (s !== undefined) body = <SavedSelectionInspector s={s} doc={doc} />;
      break;
    }
    case 'track':
    case 'controller':
    case 'graph':
    case 'node':
    case 'prop':
    case 'canvas':
    case 'bus':
    case 'port':
      body = null;
  }
  return <div className={css.inspector}>{body ?? <p className={css.muted}>This item no longer exists.</p>}</div>;
}

function Title({
  glyph,
  name,
  kind,
  path,
  disabled = false,
}: {
  readonly glyph: string;
  readonly name: string;
  readonly kind: string;
  readonly path: string;
  readonly disabled?: boolean;
}) {
  const services = useServices();
  return (
    <div className={css.inspectorHead}>
      <span className={css.inspectorGlyph} aria-hidden>
        {glyph}
      </span>
      <div style={{ minWidth: 0, flex: '1 1 auto' }}>
        <CommitInput
          label={`${kind} name`}
          value={name}
          disabled={disabled}
          onCommit={(v) => {
            if (v.trim() !== '') void setStage(services, `${path}/name`, v.trim(), `Rename ${kind.toLowerCase()}`);
          }}
        />
        <div className={css.muted}>{kind}</div>
      </div>
    </div>
  );
}

function TransformSection({
  t,
  path,
  disabled,
}: {
  readonly t: Transform3;
  readonly path: string;
  readonly disabled: boolean;
}) {
  const services = useServices();
  const send = (next: Transform3, g: StageGesture | null): void => {
    void setStage(services, `${path}/transform`, next as unknown as Json, 'Transform', g?.group);
  };
  return (
    <Section title="Transform">
      <Vec3Row
        label="Position"
        value={t.translation}
        unit="m"
        decimals={3}
        disabled={disabled}
        send={(v, g) => {
          send({ ...t, translation: v }, g);
        }}
      />
      <Vec3Row
        label="Rotation"
        value={quatToEuler(t.rotation)}
        step={1}
        unit="°"
        decimals={1}
        disabled={disabled}
        send={(v, g) => {
          send({ ...t, rotation: eulerToQuat(v) }, g);
        }}
      />
    </Section>
  );
}

function AssemblyInspector({ a, doc }: { readonly a: Assembly; readonly doc: StageDoc }) {
  const services = useServices();
  const path = `/stage/assemblies/${esc(a.id)}`;
  const children = [
    ...Object.values(doc.assemblies).filter((x) => x.parent === a.id),
    ...Object.values(doc.props).filter((p) => p.parent === a.id),
  ];
  return (
    <>
      <Title glyph="▣" name={a.name} kind="Assembly" path={path} disabled={a.locked} />
      <TransformSection t={a.transform} path={path} disabled={a.locked} />
      <Section title="Contents">
        {children.length === 0 ? (
          <p className={css.muted}>Empty. Drag props onto the assembly in the props list.</p>
        ) : (
          <ul className={css.list}>
            {children.map((c) => (
              <li key={c.id} className={css.listItem}>
                {c.name}
              </li>
            ))}
          </ul>
        )}
        <CheckRow
          label="Locked"
          checked={a.locked}
          onChange={(v) => {
            void setStage(services, `${path}/locked`, v, v ? 'Lock assembly' : 'Unlock assembly');
          }}
        />
        <div className={css.actions}>
          <Button
            size="compact"
            onClick={() => {
              void applyStage(services, [{ op: 'remove_assembly', assembly: a.id }], 'Remove assembly');
            }}
          >
            Remove assembly
          </Button>
        </div>
      </Section>
    </>
  );
}

function memberLabel(doc: StageDoc, m: Group['members'][number]): string {
  if (m.kind === 'group') return `Group ${doc.groups[m.id]?.name ?? m.id}`;
  if (m.kind === 'sub_prop') return `${doc.props[m.prop]?.name ?? m.prop} / ${doc.subprops[m.sub]?.name ?? m.sub}`;
  return 'Prop' in m.id ? (doc.props[m.id.Prop]?.name ?? m.id.Prop) : `Fixture ${m.id.Fixture}`;
}

const GROUP_BUFFERS = [
  { value: 'default', label: 'Default' },
  { value: 'horizontal_per_member', label: 'Horizontal per member' },
  { value: 'vertical_per_member', label: 'Vertical per member' },
] as const;

function GroupInspector({ g, doc }: { readonly g: Group; readonly doc: StageDoc }) {
  const services = useServices();
  const path = `/stage/groups/${esc(g.id)}`;
  const tags = useMemo(() => [...tagIndex(doc).keys()], [doc]);
  const buffer = g.buffer.kind === 'style' ? 'default' : g.buffer.kind;
  return (
    <>
      <Title glyph="◇" name={g.name} kind="Group" path={path} />
      <Section title={`Members (${String(g.members.length)})`}>
        <ul className={css.list}>
          {g.members.map((m, i) => (
            <li key={i} className={css.listItem}>
              <span style={{ flex: '1 1 auto' }}>{memberLabel(doc, m)}</span>
              <button
                type="button"
                className={css.tagRemove}
                aria-label={`Remove ${memberLabel(doc, m)} from the group`}
                onClick={() => {
                  void applyStage(
                    services,
                    [{ op: 'set_group_members', group: g.id, members: g.members.filter((_, k) => k !== i) }],
                    'Group members',
                  );
                }}
              >
                ×
              </button>
            </li>
          ))}
        </ul>
      </Section>
      <Section title="Buffer">
        <BufferMapView target={{ group: g.id }} version={{ members: g.members, buffer: g.buffer }} />
        <SelectRow<GroupBufferStyle['kind']>
          label="Buffer style"
          value={buffer}
          options={GROUP_BUFFERS}
          onChange={(kind) => {
            void setStage(services, `${path}/buffer`, { kind }, 'Group buffer');
          }}
        />
        <TagsRow
          tags={g.tags}
          suggestions={tags}
          onChange={(next) => {
            void applyStage(services, [{ op: 'set_tags', target: { kind: 'group', id: g.id }, tags: next }], 'Tags');
          }}
        />
        <div className={css.actions}>
          <Button
            size="compact"
            onClick={() => {
              void applyStage(services, [{ op: 'remove_group', group: g.id }], 'Remove group');
            }}
          >
            Remove group
          </Button>
        </div>
      </Section>
    </>
  );
}

function SubPropInspector({ s, doc }: { readonly s: SubProp; readonly doc: StageDoc }) {
  const services = useServices();
  const path = `/stage/subprops/${esc(s.id)}`;
  const nodesText =
    s.nodes.kind === 'ranges'
      ? formatRanges(s.nodes.nodes)
      : (s.nodes.kind === 'strands' ? s.nodes.strands : s.nodes.strings).map((n) => String(n + 1)).join(', ');
  return (
    <>
      <Title glyph="◫" name={s.name} kind="Subprop" path={path} />
      <Section title="Buffer">
        <BufferMapView target={{ subprop: s.id }} version={{ nodes: s.nodes }} />
      </Section>
      <Section title="Nodes">
        <Row label="Prop">
          <span>{doc.props[s.prop]?.name ?? s.prop}</span>
        </Row>
        <SelectRow
          label="Select by"
          value={s.nodes.kind}
          options={[
            { value: 'ranges', label: 'Node ranges' },
            { value: 'strands', label: 'Strands' },
            { value: 'strings', label: 'Strings' },
          ]}
          onChange={(kind) => {
            const nodes =
              kind === 'ranges'
                ? { kind, nodes: [{ start: 0, end: 1 }] }
                : kind === 'strands'
                  ? { kind, strands: [0] }
                  : { kind, strings: [0] };
            void setStage(services, `${path}/nodes`, nodes, 'Subprop nodes');
          }}
        />
        <TextRow
          label={s.nodes.kind === 'ranges' ? 'Nodes' : s.nodes.kind === 'strands' ? 'Strands' : 'Strings'}
          value={nodesText}
          onCommit={(text) => {
            let nodes: Json | null = null;
            if (s.nodes.kind === 'ranges') {
              const r = parseRanges(text);
              if (r !== null) nodes = { kind: 'ranges', nodes: r as unknown as Json };
            } else {
              const list = text
                .split(/[,\s]+/)
                .filter((x) => x !== '')
                .map(Number);
              if (list.every((n) => Number.isInteger(n) && n >= 1))
                nodes =
                  s.nodes.kind === 'strands'
                    ? { kind: 'strands', strands: list.map((n) => n - 1) }
                    : { kind: 'strings', strings: list.map((n) => n - 1) };
            }
            if (nodes === null) {
              services.toasts.push({ severity: 'warn', message: 'Use numbers or ranges like "1-10, 25".' });
              return;
            }
            void setStage(services, `${path}/nodes`, nodes, 'Subprop nodes');
          }}
        />
        <SelectRow
          label="Buffer"
          value={s.buffer.kind === 'style' ? 'parent_crop' : s.buffer.kind}
          options={[
            { value: 'parent_crop', label: 'Crop of the prop buffer' },
            { value: 'line', label: 'Line' },
          ]}
          onChange={(kind) => {
            void setStage(services, `${path}/buffer`, { kind }, 'Subprop buffer');
          }}
        />
        <div className={css.actions}>
          <Button
            size="compact"
            onClick={() => {
              void applyStage(services, [{ op: 'remove_sub_prop', subprop: s.id }], 'Remove subprop');
            }}
          >
            Remove subprop
          </Button>
        </div>
      </Section>
    </>
  );
}

function SceneryInspector({ s }: { readonly s: Scenery }) {
  const services = useServices();
  const path = `/stage/scenery/${esc(s.id)}`;
  return (
    <>
      <Title glyph="▤" name={s.name} kind="Scenery" path={path} disabled={s.locked} />
      <TransformSection t={s.transform} path={path} disabled={s.locked} />
      <Section title="Appearance">
        <Row label="Kind">
          <span>{s.kind.kind === 'box' ? 'Box' : s.kind.kind === 'image' ? 'Image' : 'Mesh'}</span>
        </Row>
        {s.kind.kind === 'box' && (
          <Vec3Row
            label="Size"
            value={s.kind.size_m}
            unit="m"
            decimals={2}
            disabled={s.locked}
            send={(v, g) => {
              void setStage(services, `${path}/kind/size_m`, v, 'Scenery size', g?.group);
            }}
          />
        )}
        <NumberRow
          label="Opacity"
          value={s.opacity}
          min={0}
          max={1}
          step={0.01}
          decimals={2}
          disabled={s.locked}
          send={(v, g) => {
            void setStage(services, `${path}/opacity`, v, 'Scenery opacity', g?.group);
          }}
        />
        <CheckRow
          label="Locked"
          checked={s.locked}
          onChange={(v) => {
            void setStage(services, `${path}/locked`, v, v ? 'Lock scenery' : 'Unlock scenery');
          }}
        />
        <div className={css.actions}>
          <Button
            size="compact"
            onClick={() => {
              void applyStage(services, [{ op: 'remove_scenery', scenery: s.id }], 'Remove scenery');
            }}
          >
            Remove scenery
          </Button>
        </div>
      </Section>
    </>
  );
}

function ViewInspector({ v }: { readonly v: View }) {
  const services = useServices();
  const bus = useViewportBus();
  const path = `/stage/views/${esc(v.id)}`;
  const c = v.camera;
  return (
    <>
      <Title glyph="◎" name={v.name} kind="Shared view" path={path} />
      <Section title="Camera">
        <Row label="Eye">
          <span className={css.mono}>{c.eye.map((n) => n.toFixed(2)).join(', ')}</span>
        </Row>
        <Row label="Target">
          <span className={css.mono}>{c.target.map((n) => n.toFixed(2)).join(', ')}</span>
        </Row>
        <Row label="Projection">
          <span>{c.fov_deg === null ? 'Orthographic' : `Perspective ${c.fov_deg.toFixed(0)}°`}</span>
        </Row>
        <Row label="Hidden">
          <span>{v.hidden.length} emitters</span>
        </Row>
        <div className={css.actions}>
          <Button
            size="compact"
            onClick={() => {
              bus.send({
                t: 'camera',
                animateMs: 200,
                cam: {
                  kind: c.fov_deg === null ? 'front' : 'perspective',
                  eye: c.eye,
                  target: c.target,
                  up: c.up,
                  fovDeg: c.fov_deg ?? 45,
                  orthoHalfHeightM: c.ortho_half_height_m,
                },
              });
            }}
          >
            Go to view
          </Button>
          <Button
            size="compact"
            onClick={() => {
              const cam = bus.get().camera;
              if (cam === null) return;
              void setStage(
                services,
                `${path}/camera`,
                {
                  eye: [...cam.eye],
                  target: [...cam.target],
                  up: [...cam.up],
                  fov_deg: cam.kind === 'perspective' ? cam.fovDeg : null,
                  ortho_half_height_m: cam.orthoHalfHeightM,
                },
                'Update view',
              );
            }}
          >
            Update from viewport
          </Button>
          <Button
            size="compact"
            onClick={() => {
              void applyStage(services, [{ op: 'remove_view', view: v.id }], 'Remove view');
            }}
          >
            Remove view
          </Button>
        </div>
      </Section>
    </>
  );
}

function SavedSelectionInspector({ s, doc }: { readonly s: NamedSelection; readonly doc: StageDoc }) {
  const services = useServices();
  const path = `/stage/selections/${esc(s.id)}`;
  const parsed = parseSelectionExpr(s.expr);
  const text = parsed === null ? '' : renderSelection(parsed, doc);
  return (
    <>
      <Title glyph="⌕" name={s.name} kind="Saved selection" path={path} />
      <Section title="Expression">
        <SelectionBuilder
          key={text}
          initial={text}
          label="Query"
          labelStyle="field"
          onApply={(expr) => {
            void setStage(services, `${path}/expr`, expr, 'Edit selection');
          }}
        />
        <div className={css.actions}>
          <Button
            size="compact"
            onClick={() => {
              void applyStage(services, [{ op: 'remove_selection', selection: s.id }], 'Remove selection');
            }}
          >
            Remove selection
          </Button>
        </div>
      </Section>
    </>
  );
}
