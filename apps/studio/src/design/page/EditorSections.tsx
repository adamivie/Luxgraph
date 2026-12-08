/**
 * Living design-system sections for the M1c editor widgets (07 §7.3, §12):
 * segmented controls, sliders, tool buttons, selects, tag inputs, vector
 * fields, swatch pickers, inspector sections, the tree list and the perf HUD.
 * Every matrix shows rest / hover / pressed / focus / disabled (VD-3) and is
 * deterministic under `?frozen` (VD-4).
 */

import { useState } from 'react';

import { GlassPanel } from '../glass/GlassPanel';
import { tokens } from '../tokens';
import { InspectorSection, PropertyRow } from '../widgets/InspectorSection';
import { PerfHud, type PerfSample } from '../widgets/PerfHud';
import { SegmentedControl } from '../widgets/SegmentedControl';
import { Select } from '../widgets/Select';
import { Slider } from '../widgets/Slider';
import { SwatchPicker } from '../widgets/SwatchPicker';
import { TagInput } from '../widgets/TagInput';
import { Toolbar, ToolButton, ToolSeparator } from '../widgets/ToolButton';
import { type TreeItem, TreeList } from '../widgets/TreeList';
import { type DemoState } from '../widgets/types';
import { Vec3Field } from '../widgets/Vec3Field';
import * as css from './page.css';

const C = tokens.color.content;
const pct = (v: number): string => `${String(Math.round(v * 100))} %`;

const STATES: readonly { readonly label: string; readonly demo?: DemoState; readonly disabled?: boolean }[] = [
  { label: 'rest' },
  { label: 'hover', demo: 'hover' },
  { label: 'pressed', demo: 'pressed' },
  { label: 'focus', demo: 'focus' },
  { label: 'disabled', disabled: true },
];

const demo = (d: DemoState | undefined): { demoState?: DemoState } => (d === undefined ? {} : { demoState: d });

/** Segmented controls and sliders (VD-3 geometry: 28 px segments, 4 px groove). */
export function SegmentedSlidersSection() {
  const [mode, setMode] = useState<'move' | 'rotate' | 'scale'>('move');
  const [space, setSpace] = useState<'world' | 'local'>('world');
  const [level, setLevel] = useState(0.72);
  return (
    <GlassPanel
      id="ds-segmented"
      title="Segmented controls · sliders"
      actions={<span className={css.note}>arrows · Home/End · drag the groove · double-click resets</span>}
    >
      <div className={css.stack}>
        <div className={css.row}>
          <SegmentedControl
            label="Gizmo"
            value={mode}
            onChange={setMode}
            options={[
              { value: 'move', label: 'Move', glyph: '✥', shortcut: 'W' },
              { value: 'rotate', label: 'Rotate', glyph: '⟳', shortcut: 'E' },
              { value: 'scale', label: 'Scale', glyph: '⤢', shortcut: 'R' },
            ]}
          />
          <SegmentedControl
            label="Space"
            size="sm"
            value={space}
            onChange={setSpace}
            options={[
              { value: 'world', label: 'World' },
              { value: 'local', label: 'Local' },
            ]}
          />
          <Slider label="Brightness" value={level} min={0} max={1} defaultValue={1} format={pct} onChange={setLevel} />
        </div>
        <div className={css.row} data-testid="segmented-matrix">
          {STATES.map((s) => (
            <div key={s.label} className={css.cell} data-cell={s.label}>
              <SegmentedControl
                label={`Segmented ${s.label}`}
                size="sm"
                value="a"
                onChange={() => undefined}
                options={[
                  { value: 'a', label: 'On' },
                  { value: 'b', label: 'Off', disabled: s.disabled ?? false, ...demo(s.demo) },
                ]}
              />
              <span className={css.cellLabel}>{s.label}</span>
            </div>
          ))}
        </div>
        <div className={css.row} data-testid="slider-matrix">
          {STATES.map((s) => (
            <div key={s.label} className={css.cell} data-cell={s.label}>
              <Slider
                label={s.label}
                hideLabel
                value={0.62}
                min={0}
                max={1}
                width={120}
                color={C[10]}
                format={pct}
                onChange={() => undefined}
                disabled={s.disabled ?? false}
                {...demo(s.demo)}
              />
              <span className={css.cellLabel}>{s.label}</span>
            </div>
          ))}
        </div>
      </div>
    </GlassPanel>
  );
}

/** Tool buttons on a toolbar (VD-3: 32 px squares, LED chip when active). */
export function ToolButtonsSection() {
  const [tool, setTool] = useState('select');
  const tools = [
    { id: 'select', label: 'Select', glyph: '↖', shortcut: 'V' },
    { id: 'move', label: 'Move', glyph: '✥', shortcut: 'W' },
    { id: 'draw', label: 'Draw line', glyph: '╱', shortcut: 'L' },
  ];
  return (
    <GlassPanel
      id="ds-tools"
      title="Tool buttons"
      actions={<span className={css.note}>roving focus · aria-pressed · disabled keeps its reason</span>}
    >
      <div className={css.stack}>
        <Toolbar label="Stage tools">
          {tools.map((t) => (
            <ToolButton
              key={t.id}
              label={t.label}
              glyph={t.glyph}
              shortcut={t.shortcut}
              active={tool === t.id}
              onClick={() => {
                setTool(t.id);
              }}
            />
          ))}
          <ToolSeparator />
          <ToolButton
            label="Wiring"
            glyph="⌁"
            disabled
            disabledReason="Select a controller first"
            onClick={() => undefined}
          />
        </Toolbar>
        <div className={css.row} data-testid="tool-matrix">
          {STATES.map((s) => (
            <div key={s.label} className={css.cell} data-cell={s.label}>
              <ToolButton
                label={`Tool ${s.label}`}
                glyph="✥"
                active={s.label === 'rest'}
                disabled={s.disabled ?? false}
                {...(s.disabled === true ? { disabledReason: 'Unavailable' } : {})}
                color={C[4]}
                onClick={() => undefined}
                {...demo(s.demo)}
              />
              <span className={css.cellLabel}>{s.label}</span>
            </div>
          ))}
        </div>
      </div>
    </GlassPanel>
  );
}

const PROTOCOLS = ['ArtNet', 'sACN (E1.31)', 'DDP', 'KiNET', 'Serial DMX'].map((p) => ({ value: p, label: p }));
const MODELS = [
  'Line',
  'Arch',
  'Matrix',
  'Tree',
  'Star',
  'Circle',
  'Spinner',
  'Icicles',
  'Window frame',
  'Cube',
  'Sphere',
  'Custom',
  'Polyline',
  'Candy cane',
].map((m) => ({ value: m, label: m, detail: 'model' }));

/** Selects, tag inputs, vector fields and swatches: the inspector field kit. */
export function InspectorFieldsSection() {
  const [protocol, setProtocol] = useState<string>('ArtNet');
  const [model, setModel] = useState<string>('Arch');
  const [tags, setTags] = useState<readonly string[]>(['roofline', 'front/left']);
  const [pos, setPos] = useState<readonly [number, number, number]>([1.25, 2, -0.5]);
  const [color, setColor] = useState<string>(C[3]);
  return (
    <GlassPanel
      id="ds-inspector"
      title="Inspector fields"
      actions={<span className={css.note}>type-ahead · Escape cancels · mixed shows —</span>}
    >
      <div className={css.stack}>
        <InspectorSection id="ds-demo-props" title="Prop">
          <PropertyRow label="Protocol">
            <Select label="Protocol" options={PROTOCOLS} value={protocol} onChange={setProtocol} />
          </PropertyRow>
          <PropertyRow label="Model" hint="searchable over 12 options">
            <Select label="Model" options={MODELS} value={model} onChange={setModel} />
          </PropertyRow>
          <PropertyRow label="Mixed">
            <Select label="Mixed protocol" options={PROTOCOLS} value={null} mixed onChange={() => undefined} />
          </PropertyRow>
          <PropertyRow label="Tags">
            <TagInput
              label="Tags"
              tags={tags}
              suggestions={['roofline', 'front/left', 'front/right', 'garage', 'tree']}
              onChange={setTags}
            />
          </PropertyRow>
          <PropertyRow label="Position">
            <Vec3Field
              label="Position"
              unit="m"
              value={pos}
              onChange={(axis, v) => {
                setPos((p) => {
                  const next: [number, number, number] = [p[0], p[1], p[2]];
                  next[axis] = v;
                  return next;
                });
              }}
            />
          </PropertyRow>
          <PropertyRow label="Rotation" hint="mixed Y across a selection">
            <Vec3Field label="Rotation" unit="deg" value={[0, null, 90]} onChange={() => undefined} />
          </PropertyRow>
          <PropertyRow label="Colour">
            <SwatchPicker label="Track colour" value={color} includeBlack onChange={setColor} />
          </PropertyRow>
        </InspectorSection>
        <div className={css.row} data-testid="select-matrix">
          {STATES.map((s) => (
            <div key={s.label} className={css.cell} data-cell={s.label}>
              <Select
                label={`Select ${s.label}`}
                options={PROTOCOLS}
                value="DDP"
                disabled={s.disabled ?? false}
                onChange={() => undefined}
                {...demo(s.demo)}
              />
              <SwatchPicker
                label={`Swatch ${s.label}`}
                value={C[12]}
                disabled={s.disabled ?? false}
                onChange={() => undefined}
                {...demo(s.demo)}
              />
              <span className={css.cellLabel}>{s.label}</span>
            </div>
          ))}
        </div>
      </div>
    </GlassPanel>
  );
}

const TREE: readonly TreeItem[] = [
  { id: 'house', label: 'House', depth: 0, expandable: true, expanded: true, color: null, glyph: '▣' },
  { id: 'roof', label: 'Roofline', depth: 1, expandable: false, expanded: false, color: C[0], detail: '300 px' },
  { id: 'win', label: 'Windows', depth: 1, expandable: true, expanded: false, color: C[6], detail: '4 props' },
  { id: 'tree', label: 'Mega tree', depth: 0, expandable: false, expanded: false, color: C[10], detail: '2 400 px' },
  { id: 'arch', label: 'Arches', depth: 0, expandable: false, expanded: false, color: C[14], locked: true },
  { id: 'off', label: 'Garage (disabled)', depth: 0, expandable: false, expanded: false, color: C[20], disabled: true },
];

const PERF: PerfSample = {
  uiFps: 60,
  mainP95Ms: 6.2,
  longTasks: 0,
  viewportFps: 58,
  viewportGpuMs: 3.4,
  streamHz: 40,
  streamDrops: 0,
  rttMs: 2,
  heapMb: 84,
};

/** The outliner tree and the performance HUD. */
export function TreePerfSection() {
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set(['roof']));
  const [items, setItems] = useState<readonly TreeItem[]>(TREE);
  return (
    <GlassPanel
      id="ds-tree"
      title="Tree list · perf HUD"
      actions={<span className={css.note}>arrows · Shift/Ctrl select · F2 rename · Alt+↑↓ reorder</span>}
    >
      <div className={css.row}>
        <div className={css.treeBox}>
          <TreeList
            label="Outliner"
            items={items}
            selected={selected}
            onSelect={(ids) => {
              setSelected(new Set(ids));
            }}
            onToggle={(id) => {
              setItems((list) => list.map((i) => (i.id === id ? { ...i, expanded: !i.expanded } : i)));
            }}
            onRename={(id, name) => {
              setItems((list) => list.map((i) => (i.id === id ? { ...i, label: name } : i)));
            }}
          />
        </div>
        <PerfHud initial={PERF} subscribe={() => () => undefined} onClose={() => undefined} />
      </div>
    </GlassPanel>
  );
}
