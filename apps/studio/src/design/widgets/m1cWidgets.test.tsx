import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { useState } from 'react';
import { describe, expect, it, vi } from 'vitest';

import { createPerfMonitor, quantile } from '../perfMonitor';
import { installDomStubs } from '../testing/domStubs';
import { tokens } from '../tokens';
import { InspectorSection, PropertyRow, readSectionOpen } from './InspectorSection';
import { PerfHud, type PerfSample, perfRows } from './PerfHud';
import { SegmentedControl } from './SegmentedControl';
import { Select, type SelectOption } from './Select';
import { Slider } from './Slider';
import { SwatchPicker } from './SwatchPicker';
import { tagError, TagInput } from './TagInput';
import { Toolbar, ToolButton } from './ToolButton';
import { type TreeItem, TreeList, treeStructure } from './TreeList';
import { M_PER_FT, Vec3Field } from './Vec3Field';

installDomStubs();

// ---------------------------------------------------------------------------------------------

type View = 'persp' | 'top' | 'front' | 'side';

function Segments({ onChange }: { readonly onChange?: (v: View) => void }) {
  const [v, setV] = useState<View>('persp');
  return (
    <SegmentedControl<View>
      label="View"
      value={v}
      onChange={(n) => {
        setV(n);
        onChange?.(n);
      }}
      options={[
        { value: 'persp', label: 'Perspective' },
        { value: 'top', label: 'Top' },
        { value: 'front', label: 'Front', disabled: true },
        { value: 'side', label: 'Side' },
      ]}
    />
  );
}

describe('SegmentedControl (radio group)', () => {
  it('exposes a named radio group with one checked, tabbable radio', () => {
    render(<Segments />);
    const group = screen.getByRole('radiogroup', { name: 'View' });
    const radios = within(group).getAllByRole('radio');
    expect(radios).toHaveLength(4);
    expect(screen.getByRole('radio', { name: 'Perspective' })).toHaveAttribute('aria-checked', 'true');
    expect(radios.filter((r) => r.tabIndex === 0)).toHaveLength(1);
  });

  it('arrows select and wrap, skipping disabled; Home/End jump', () => {
    const changes: View[] = [];
    render(<Segments onChange={(v) => changes.push(v)} />);
    const first = screen.getByRole('radio', { name: 'Perspective' });
    first.focus();
    fireEvent.keyDown(first, { key: 'ArrowRight' });
    fireEvent.keyDown(screen.getByRole('radio', { name: 'Top' }), { key: 'ArrowRight' });
    expect(changes).toEqual(['top', 'side']);
    expect(screen.getByRole('radio', { name: 'Side' })).toHaveFocus();
    fireEvent.keyDown(screen.getByRole('radio', { name: 'Side' }), { key: 'ArrowRight' });
    expect(changes.at(-1)).toBe('persp');
    fireEvent.keyDown(first, { key: 'End' });
    expect(changes.at(-1)).toBe('side');
  });

  it('ignores clicks on disabled segments', () => {
    const onChange = vi.fn();
    render(<Segments onChange={onChange} />);
    fireEvent.click(screen.getByRole('radio', { name: 'Front' }));
    expect(onChange).not.toHaveBeenCalled();
  });

  it('icon-only segments are named by their label', () => {
    render(
      <SegmentedControl
        label="Gizmo space"
        iconOnly
        value="world"
        onChange={() => undefined}
        options={[
          { value: 'world', label: 'World', glyph: '◎' },
          { value: 'local', label: 'Local', glyph: '◇' },
        ]}
      />,
    );
    expect(screen.getByRole('radio', { name: 'World' })).toHaveTextContent('◎');
  });
});

// ---------------------------------------------------------------------------------------------

function ControlledSlider({ onCommit }: { readonly onCommit?: (v: number) => void }) {
  const [v, setV] = useState(1);
  return (
    <Slider
      label="Test level"
      value={v}
      min={0}
      max={1}
      step={0.01}
      defaultValue={1}
      format={(x) => `${String(Math.round(x * 100))} %`}
      onChange={setV}
      {...(onCommit === undefined ? {} : { onCommit })}
    />
  );
}

describe('Slider', () => {
  it('is a labelled slider defaulting to full level (no cap)', () => {
    render(<ControlledSlider />);
    const s = screen.getByRole('slider', { name: 'Test level' });
    expect(s).toHaveAttribute('aria-valuenow', '1');
    expect(s).toHaveAttribute('aria-valuemax', '1');
    expect(s).toHaveAttribute('aria-valuetext', '100 %');
  });

  it('steps with keys and commits each key gesture', () => {
    const onCommit = vi.fn();
    render(<ControlledSlider onCommit={onCommit} />);
    const s = screen.getByRole('slider', { name: 'Test level' });
    fireEvent.keyDown(s, { key: 'ArrowLeft' });
    expect(s).toHaveAttribute('aria-valuenow', '0.99');
    fireEvent.keyDown(s, { key: 'PageDown' });
    expect(s).toHaveAttribute('aria-valuenow', '0.89');
    fireEvent.keyDown(s, { key: 'Home' });
    expect(s).toHaveAttribute('aria-valuenow', '0');
    expect(onCommit).toHaveBeenLastCalledWith(0);
    fireEvent.keyDown(s, { key: 'End' });
    expect(onCommit).toHaveBeenLastCalledWith(1);
    expect(onCommit).toHaveBeenCalledTimes(4);
  });

  it('Escape during a drag restores the start value and does not commit', () => {
    const onCommit = vi.fn();
    render(<ControlledSlider onCommit={onCommit} />);
    const s = screen.getByRole('slider', { name: 'Test level' });
    fireEvent.pointerDown(screen.getByRole('slider').querySelector('[data-part="cap"]') ?? s, {
      button: 0,
      pointerId: 1,
      clientX: 100,
    });
    fireEvent.pointerMove(s, { pointerId: 1, clientX: 20 });
    expect(Number(s.getAttribute('aria-valuenow'))).toBeLessThan(1);
    fireEvent.keyDown(s, { key: 'Escape' });
    expect(s).toHaveAttribute('aria-valuenow', '1');
    expect(onCommit).not.toHaveBeenCalled();
  });
});

// ---------------------------------------------------------------------------------------------

const ORDERS: readonly SelectOption<string>[] = [
  { value: 'RGB', label: 'RGB' },
  { value: 'RBG', label: 'RBG' },
  { value: 'GRB', label: 'GRB', detail: 'WS2812' },
  { value: 'GBR', label: 'GBR', disabled: true },
  { value: 'BRG', label: 'BRG' },
  { value: 'BGR', label: 'BGR' },
];

function ControlledSelect(props: { readonly onChange?: (v: string) => void; readonly searchable?: boolean }) {
  const [v, setV] = useState<string | null>('RGB');
  return (
    <Select
      label="Colour order"
      options={ORDERS}
      value={v}
      {...(props.searchable === undefined ? {} : { searchable: props.searchable })}
      onChange={(n) => {
        setV(n);
        props.onChange?.(n);
      }}
    />
  );
}

describe('Select (combobox + listbox)', () => {
  it('opens with the current option active and chooses with Enter', () => {
    const onChange = vi.fn();
    render(<ControlledSelect onChange={onChange} />);
    const box = screen.getByRole('combobox', { name: 'Colour order' });
    expect(box).toHaveAttribute('aria-expanded', 'false');
    box.focus();
    fireEvent.keyDown(box, { key: 'ArrowDown' });
    expect(box).toHaveAttribute('aria-expanded', 'true');
    const list = screen.getByRole('listbox', { name: 'Colour order' });
    const activeId = box.getAttribute('aria-activedescendant');
    expect(activeId).not.toBeNull();
    expect(document.getElementById(activeId ?? '')).toHaveTextContent('RGB');
    fireEvent.keyDown(box, { key: 'ArrowDown' });
    fireEvent.keyDown(box, { key: 'ArrowDown' });
    // GBR is disabled: Down from GRB skips to BRG.
    fireEvent.keyDown(box, { key: 'ArrowDown' });
    expect(document.getElementById(box.getAttribute('aria-activedescendant') ?? '')).toHaveTextContent('BRG');
    fireEvent.keyDown(box, { key: 'Enter' });
    expect(onChange).toHaveBeenCalledWith('BRG');
    expect(list).not.toBeInTheDocument();
    expect(box).toHaveTextContent('BRG');
    expect(box).toHaveFocus();
  });

  it('Escape closes without changing the value', () => {
    const onChange = vi.fn();
    render(<ControlledSelect onChange={onChange} />);
    const box = screen.getByRole('combobox', { name: 'Colour order' });
    fireEvent.click(box);
    fireEvent.keyDown(box, { key: 'End' });
    fireEvent.keyDown(box, { key: 'Escape' });
    expect(onChange).not.toHaveBeenCalled();
    expect(box).toHaveTextContent('RGB');
    expect(screen.queryByRole('listbox')).not.toBeInTheDocument();
  });

  it('type-ahead jumps to the next matching option', () => {
    render(<ControlledSelect />);
    const box = screen.getByRole('combobox', { name: 'Colour order' });
    fireEvent.click(box);
    fireEvent.keyDown(box, { key: 'b', timeStamp: 1000 });
    expect(document.getElementById(box.getAttribute('aria-activedescendant') ?? '')).toHaveTextContent('BRG');
    fireEvent.keyDown(box, { key: 'b', timeStamp: 3000 });
    expect(document.getElementById(box.getAttribute('aria-activedescendant') ?? '')).toHaveTextContent('BGR');
  });

  it('searchable lists filter as you type and pick with a click', () => {
    const onChange = vi.fn();
    render(<ControlledSelect searchable onChange={onChange} />);
    fireEvent.click(screen.getByRole('combobox', { name: 'Colour order' }));
    const filter = screen.getByRole('combobox', { name: 'Filter Colour order' });
    expect(filter).toHaveFocus();
    fireEvent.change(filter, { target: { value: 'ws28' } });
    const options = screen.getAllByRole('option');
    expect(options).toHaveLength(1);
    fireEvent.click(options[0] ?? filter);
    expect(onChange).toHaveBeenCalledWith('GRB');
  });

  it('shows "—" for a mixed multi-selection value', () => {
    render(<Select label="Model" options={ORDERS} value="RGB" mixed onChange={() => undefined} />);
    expect(screen.getByRole('combobox', { name: 'Model' })).toHaveTextContent('—');
  });
});

// ---------------------------------------------------------------------------------------------

function ControlledTags(props: { readonly onChange?: (t: readonly string[]) => void }) {
  const [tags, setTags] = useState<readonly string[]>(['roof']);
  return (
    <TagInput
      label="Tags"
      tags={tags}
      suggestions={['roof', 'roofline', 'tree', 'trees/left']}
      onChange={(t) => {
        setTags(t);
        props.onChange?.(t);
      }}
    />
  );
}

describe('TagInput', () => {
  it('validates against the 03 grammar', () => {
    expect(tagError('roof', [])).toBeNull();
    expect(tagError('a/b.c-d_1', [])).toBeNull();
    expect(tagError('Roof', [])).not.toBeNull();
    expect(tagError('has space', [])).not.toBeNull();
    expect(tagError('roof', ['roof'])).toContain('already');
  });

  it('adds on Enter and comma, lowercasing; Backspace removes the last chip', () => {
    const onChange = vi.fn();
    render(<ControlledTags onChange={onChange} />);
    const input = screen.getByRole('combobox', { name: 'Tags' });
    fireEvent.change(input, { target: { value: 'Front' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onChange).toHaveBeenLastCalledWith(['roof', 'front']);
    fireEvent.change(input, { target: { value: 'eaves' } });
    fireEvent.keyDown(input, { key: ',' });
    expect(onChange).toHaveBeenLastCalledWith(['roof', 'front', 'eaves']);
    fireEvent.keyDown(input, { key: 'Backspace' });
    expect(onChange).toHaveBeenLastCalledWith(['roof', 'front']);
  });

  it('shows an inline error for an invalid tag and keeps the text', () => {
    render(<ControlledTags />);
    const input = screen.getByRole('combobox', { name: 'Tags' });
    fireEvent.change(input, { target: { value: 'bad tag!' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(screen.getByRole('alert')).toHaveTextContent('lowercase');
    expect(input).toHaveAttribute('aria-invalid', 'true');
    expect(input).toHaveValue('bad tag!');
  });

  it('suggests existing tags (excluding chosen ones) and picks with arrows + Enter', () => {
    const onChange = vi.fn();
    render(<ControlledTags onChange={onChange} />);
    const input = screen.getByRole('combobox', { name: 'Tags' });
    fireEvent.change(input, { target: { value: 'r' } });
    const list = screen.getByRole('listbox', { name: 'Tags suggestions' });
    expect(
      within(list)
        .getAllByRole('option')
        .map((o) => o.textContent),
    ).toEqual(['roofline']);
    fireEvent.keyDown(input, { key: 'ArrowDown' });
    expect(input.getAttribute('aria-activedescendant')).not.toBeNull();
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onChange).toHaveBeenLastCalledWith(['roof', 'roofline']);
  });

  it('chips have a named remove button', () => {
    const onChange = vi.fn();
    render(<ControlledTags onChange={onChange} />);
    fireEvent.click(screen.getByRole('button', { name: 'Remove tag roof' }));
    expect(onChange).toHaveBeenLastCalledWith([]);
  });
});

// ---------------------------------------------------------------------------------------------

describe('Vec3Field', () => {
  it('names each axis and converts imperial display units back to metres', () => {
    const onChange = vi.fn();
    render(<Vec3Field label="Position" value={[1, 2, 3]} unit="m" displayUnits="imperial" onChange={onChange} />);
    expect(screen.getByRole('group', { name: 'Position' })).toBeInTheDocument();
    const x = screen.getByRole('spinbutton', { name: 'Position X' });
    expect(x.getAttribute('aria-valuetext')).toBe(`${(1 / M_PER_FT).toFixed(2)} ft`);
    fireEvent.keyDown(x, { key: 'ArrowUp' });
    const [axis, metres] = onChange.mock.calls[0] as [number, number];
    expect(axis).toBe(0);
    expect(metres).toBeCloseTo((Number((1 / M_PER_FT).toFixed(2)) + 0.01) * M_PER_FT, 6);
  });

  it('shows mixed axes as "—" and lets the operator type one value for all', () => {
    const onChange = vi.fn();
    const onCommit = vi.fn();
    render(<Vec3Field label="Rotation" value={[0, null, 90]} unit="deg" onChange={onChange} onCommit={onCommit} />);
    const y = screen.getByRole('spinbutton', { name: 'Rotation Y' });
    expect(y).toHaveTextContent('—');
    expect(y).toHaveAttribute('aria-valuetext', 'mixed');
    // Steps are off while mixed.
    fireEvent.keyDown(y, { key: 'ArrowUp' });
    expect(onChange).not.toHaveBeenCalled();
    fireEvent.keyDown(y, { key: 'Enter' });
    const input = screen.getByRole('textbox', { name: 'Rotation Y value' });
    fireEvent.change(input, { target: { value: '45' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onChange).toHaveBeenCalledWith(1, 45);
    expect(onCommit).toHaveBeenCalledTimes(1);
  });
});

// ---------------------------------------------------------------------------------------------

describe('Toolbar / ToolButton', () => {
  function Tools({ onClick }: { readonly onClick: (t: string) => void }) {
    return (
      <Toolbar label="Stage tools">
        <ToolButton
          label="Select"
          glyph="⬚"
          shortcut="V"
          onClick={() => {
            onClick('select');
          }}
        />
        <ToolButton
          label="Move"
          glyph="✥"
          shortcut="G"
          active
          onClick={() => {
            onClick('move');
          }}
        />
        <ToolButton
          label="Rotate"
          glyph="⟳"
          disabled
          disabledReason="Unlock to rotate"
          onClick={() => {
            onClick('rotate');
          }}
        />
      </Toolbar>
    );
  }

  it('has one tab stop (the active tool) and roves with arrows, Home/End', () => {
    render(<Tools onClick={() => undefined} />);
    const bar = screen.getByRole('toolbar', { name: 'Stage tools' });
    const buttons = within(bar).getAllByRole('button');
    expect(buttons.map((b) => b.tabIndex)).toEqual([-1, 0, -1]);
    const move = screen.getByRole('button', { name: 'Move' });
    expect(move).toHaveAttribute('aria-pressed', 'true');
    move.focus();
    fireEvent.keyDown(move, { key: 'ArrowRight' });
    expect(screen.getByRole('button', { name: 'Rotate' })).toHaveFocus();
    fireEvent.keyDown(document.activeElement ?? bar, { key: 'Home' });
    expect(screen.getByRole('button', { name: 'Select' })).toHaveFocus();
    expect(buttons.map((b) => b.tabIndex)).toEqual([0, -1, -1]);
  });

  it('a disabled tool stays focusable, ignores clicks and explains why', () => {
    const onClick = vi.fn();
    render(<Tools onClick={onClick} />);
    const rotate = screen.getByRole('button', { name: 'Rotate' });
    expect(rotate).toHaveAttribute('aria-disabled', 'true');
    fireEvent.click(rotate);
    expect(onClick).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole('button', { name: 'Select' }));
    expect(onClick).toHaveBeenCalledWith('select');
  });
});

// ---------------------------------------------------------------------------------------------

describe('InspectorSection / PropertyRow', () => {
  it('collapses with aria-expanded and persists the state per id', () => {
    const { unmount } = render(
      <InspectorSection id="test-transform" title="Transform">
        <PropertyRow label="Name" htmlFor="name-input">
          <input id="name-input" />
        </PropertyRow>
      </InspectorSection>,
    );
    const toggle = screen.getByRole('button', { name: 'Transform' });
    expect(toggle).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByLabelText('Name')).toBeVisible();
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute('aria-expanded', 'false');
    expect(readSectionOpen('test-transform', true)).toBe(false);
    unmount();
    render(
      <InspectorSection id="test-transform" title="Transform">
        <PropertyRow label="Name" hint="Unique per project">
          <span>value</span>
        </PropertyRow>
      </InspectorSection>,
    );
    expect(screen.getByRole('button', { name: 'Transform' })).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getByRole('region', { name: 'Transform' })).toBeInTheDocument();
  });
});

// ---------------------------------------------------------------------------------------------

const TREE: readonly TreeItem[] = [
  { id: 'g1', label: 'Roofline', depth: 0, expandable: true, expanded: true, color: '#FF3B5C' },
  { id: 'p1', label: 'Eave left', depth: 1, expandable: false, expanded: false, color: '#FF8A3D' },
  { id: 'p2', label: 'Eave right', depth: 1, expandable: false, expanded: false, color: null, locked: true },
  { id: 'g2', label: 'Trees', depth: 0, expandable: true, expanded: false, color: '#3DDC97', detail: '12' },
  { id: 'p3', label: 'Arch', depth: 0, expandable: false, expanded: false, color: null },
];

function ControlledTree(props: {
  readonly onToggle?: (id: string) => void;
  readonly onReorder?: (id: string, before: string | null) => void;
  readonly onRename?: (id: string, name: string) => void;
  readonly onContextMenu?: (id: string, x: number, y: number) => void;
}) {
  const [sel, setSel] = useState<ReadonlySet<string>>(new Set());
  return (
    <>
      <TreeList
        label="Props"
        items={TREE}
        selected={sel}
        onSelect={(ids) => {
          setSel(new Set(ids));
        }}
        onToggle={props.onToggle ?? (() => undefined)}
        {...(props.onReorder === undefined ? {} : { onReorder: props.onReorder })}
        {...(props.onRename === undefined ? {} : { onRename: props.onRename })}
        {...(props.onContextMenu === undefined ? {} : { onContextMenu: props.onContextMenu })}
      />
      <output data-testid="sel">{[...sel].join(',')}</output>
    </>
  );
}

describe('TreeList', () => {
  it('computes levels, positions and set sizes from depths', () => {
    expect(treeStructure(TREE)).toEqual({
      parent: [-1, 0, 0, -1, -1],
      posinset: [1, 1, 2, 2, 3],
      setsize: [3, 2, 2, 3, 3],
    });
  });

  it('renders an ARIA tree with levels and expanded state', () => {
    render(<ControlledTree />);
    const tree = screen.getByRole('tree', { name: 'Props' });
    expect(tree).toHaveAttribute('aria-multiselectable', 'true');
    const items = within(tree).getAllByRole('treeitem');
    expect(items).toHaveLength(5);
    expect(items[0]).toHaveAttribute('aria-level', '1');
    expect(items[0]).toHaveAttribute('aria-expanded', 'true');
    expect(items[1]).toHaveAttribute('aria-level', '2');
    expect(items[2]).toHaveAccessibleName('Eave right (locked)');
    expect(items[4]).not.toHaveAttribute('aria-expanded');
  });

  it('arrows move and select; Shift extends; Ctrl+A selects all', () => {
    render(<ControlledTree />);
    const tree = screen.getByRole('tree');
    tree.focus();
    fireEvent.keyDown(tree, { key: 'ArrowDown' });
    expect(screen.getByTestId('sel')).toHaveTextContent('p1');
    fireEvent.keyDown(tree, { key: 'ArrowDown', shiftKey: true });
    fireEvent.keyDown(tree, { key: 'ArrowDown', shiftKey: true });
    expect(screen.getByTestId('sel')).toHaveTextContent('p1,p2,g2');
    expect(document.getElementById(tree.getAttribute('aria-activedescendant') ?? '')).toHaveTextContent('Trees');
    fireEvent.keyDown(tree, { key: 'a', ctrlKey: true });
    expect(screen.getByTestId('sel')).toHaveTextContent('g1,p1,p2,g2,p3');
  });

  it('Right expands / enters, Left goes to the parent / collapses', () => {
    const onToggle = vi.fn();
    render(<ControlledTree onToggle={onToggle} />);
    const tree = screen.getByRole('tree');
    fireEvent.click(screen.getByText('Eave right'));
    fireEvent.keyDown(tree, { key: 'ArrowLeft' });
    expect(screen.getByTestId('sel')).toHaveTextContent('g1');
    fireEvent.keyDown(tree, { key: 'ArrowLeft' });
    expect(onToggle).toHaveBeenLastCalledWith('g1');
    fireEvent.click(screen.getByText('Trees'));
    fireEvent.keyDown(tree, { key: 'ArrowRight' });
    expect(onToggle).toHaveBeenLastCalledWith('g2');
  });

  it('Ctrl+click toggles and Shift+click selects a range', () => {
    render(<ControlledTree />);
    fireEvent.click(screen.getByText('Roofline'));
    fireEvent.click(screen.getByText('Arch'), { ctrlKey: true });
    expect(screen.getByTestId('sel')).toHaveTextContent('g1,p3');
    fireEvent.click(screen.getByText('Eave left'));
    fireEvent.click(screen.getByText('Trees'), { shiftKey: true });
    expect(screen.getByTestId('sel')).toHaveTextContent('p1,p2,g2');
  });

  it('type-ahead focuses the next match', () => {
    render(<ControlledTree />);
    const tree = screen.getByRole('tree');
    fireEvent.keyDown(tree, { key: 't', timeStamp: 100 });
    expect(screen.getByTestId('sel')).toHaveTextContent('g2');
  });

  it('F2 renames inline (Enter commits, locked rows refuse)', () => {
    const onRename = vi.fn();
    render(<ControlledTree onRename={onRename} />);
    const tree = screen.getByRole('tree');
    fireEvent.click(screen.getByText('Arch'));
    fireEvent.keyDown(tree, { key: 'F2' });
    const input = screen.getByRole('textbox', { name: 'Rename Arch' });
    fireEvent.change(input, { target: { value: 'Garden arch' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(onRename).toHaveBeenCalledTimes(1);
    expect(onRename).toHaveBeenCalledWith('p3', 'Garden arch');
    fireEvent.click(screen.getByText('Eave right'));
    fireEvent.keyDown(tree, { key: 'F2' });
    expect(screen.queryByRole('textbox')).not.toBeInTheDocument();
  });

  it('Alt+arrows reorder; Shift+F10 opens the context menu', () => {
    const onReorder = vi.fn();
    const onContextMenu = vi.fn();
    render(<ControlledTree onReorder={onReorder} onContextMenu={onContextMenu} />);
    const tree = screen.getByRole('tree');
    fireEvent.click(screen.getByText('Trees'));
    fireEvent.keyDown(tree, { key: 'ArrowUp', altKey: true });
    expect(onReorder).toHaveBeenLastCalledWith('g2', 'p2');
    fireEvent.keyDown(tree, { key: 'ArrowDown', altKey: true });
    expect(onReorder).toHaveBeenLastCalledWith('g2', null);
    fireEvent.keyDown(tree, { key: 'F10', shiftKey: true });
    expect(onContextMenu).toHaveBeenCalledWith('g2', expect.any(Number), expect.any(Number));
  });

  it('virtualises: renders a window of rows out of 10 000', () => {
    const many: TreeItem[] = Array.from({ length: 10_000 }, (_, i) => ({
      id: `p${String(i)}`,
      label: `Prop ${String(i)}`,
      depth: 0,
      expandable: false,
      expanded: false,
      color: null,
    }));
    render(
      <TreeList label="Many" items={many} selected={new Set()} onSelect={() => undefined} onToggle={() => undefined} />,
    );
    const rendered = screen.getAllByRole('treeitem').length;
    expect(rendered).toBeGreaterThan(0);
    expect(rendered).toBeLessThan(100);
  });
});

// ---------------------------------------------------------------------------------------------

describe('SwatchPicker', () => {
  it('opens a radio grid, navigates in 2-D and chooses', () => {
    const onChange = vi.fn();
    render(<SwatchPicker label="Track colour" value={tokens.color.content[0]} onChange={onChange} includeBlack />);
    const trigger = screen.getByRole('button', { name: `Track colour: ${tokens.color.content[0]}` });
    fireEvent.click(trigger);
    const group = screen.getByRole('radiogroup', { name: 'Track colour' });
    const radios = within(group).getAllByRole('radio');
    expect(radios).toHaveLength(25);
    expect(radios[0]).toHaveAttribute('aria-checked', 'true');
    expect(radios[0]).toHaveFocus();
    fireEvent.keyDown(radios[0] ?? group, { key: 'ArrowDown' });
    expect(radios[8]).toHaveFocus();
    fireEvent.keyDown(radios[8] ?? group, { key: 'ArrowRight' });
    expect(radios[9]).toHaveFocus();
    fireEvent.keyDown(radios[9] ?? group, { key: 'Enter' });
    expect(onChange).toHaveBeenCalledWith(tokens.color.content[9]);
    expect(screen.queryByRole('radiogroup')).not.toBeInTheDocument();
  });

  it('offers black as a named hollow swatch', () => {
    render(<SwatchPicker label="Test colour" value="#000000" onChange={() => undefined} includeBlack />);
    fireEvent.click(screen.getByRole('button', { name: 'Test colour: #000000' }));
    expect(screen.getByRole('radio', { name: 'Black (off)' })).toHaveAttribute('aria-checked', 'true');
  });
});

// ---------------------------------------------------------------------------------------------

const SAMPLE: PerfSample = {
  uiFps: 60,
  mainP95Ms: 9.4,
  longTasks: 0,
  viewportFps: 42,
  viewportGpuMs: 6.1,
  streamHz: 30,
  streamDrops: 2,
  rttMs: 3,
  heapMb: null,
};

describe('PerfHud and the perf monitor', () => {
  it('rates each metric against the §23 budgets', () => {
    const rows = new Map(perfRows(SAMPLE).map((r) => [r.key, r]));
    expect(rows.get('ui')?.state).toBe('ok');
    expect(rows.get('p95')?.state).toBe('ok');
    expect(rows.get('vp')?.state).toBe('warn');
    expect(rows.get('drops')?.state).toBe('warn');
    expect(rows.get('heap')?.value).toBe('—');
    expect(perfRows({ ...SAMPLE, mainP95Ms: 20 }).find((r) => r.key === 'p95')?.state).toBe('error');
  });

  it('renders samples from its source and closes on Escape', () => {
    let push: ((s: PerfSample) => void) | null = null;
    const onClose = vi.fn();
    render(
      <PerfHud
        subscribe={(l) => {
          push = l;
          return () => {
            push = null;
          };
        }}
        onClose={onClose}
      />,
    );
    expect(screen.getByText('Measuring…')).toBeInTheDocument();
    act(() => {
      push?.(SAMPLE);
    });
    expect(screen.getByRole('region', { name: 'Performance' })).toHaveTextContent('60 fps');
    fireEvent.keyDown(screen.getByRole('button', { name: 'Close performance HUD' }), { key: 'Escape' });
    expect(onClose).toHaveBeenCalled();
  });

  it('quantile is nearest-rank', () => {
    expect(quantile([], 0.95)).toBe(0);
    expect(quantile([1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 0.95)).toBe(10);
    expect(quantile([5, 1, 3], 0.5)).toBe(3);
  });

  it('samples frame deltas per window and runs only while subscribed', () => {
    let t = 0;
    const frames: ((t: number) => void)[] = [];
    const cancel = vi.fn();
    const monitor = createPerfMonitor({
      windowMs: 100,
      now: () => t,
      requestFrame: (cb) => frames.push(cb),
      cancelFrame: cancel,
      observeLongTasks: null,
      heapMb: () => 12,
    });
    const samples: PerfSample[] = [];
    const off = monitor.subscribe((s) => samples.push(s));
    monitor.report({ viewportFps: 55, rttMs: 4 });
    monitor.countDrops(3);
    for (let i = 0; i < 8; i++) {
      t += i === 5 ? 40 : 16;
      const cb = frames.shift();
      cb?.(t);
    }
    expect(samples).toHaveLength(1);
    const s = samples[0];
    expect(s?.viewportFps).toBe(55);
    expect(s?.streamDrops).toBe(3);
    expect(s?.heapMb).toBe(12);
    expect(s?.mainP95Ms).toBe(40);
    expect(monitor.latest()).toBe(s);
    off();
    expect(cancel).toHaveBeenCalled();
  });
});
