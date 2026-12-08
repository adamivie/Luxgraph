import { fireEvent, render, screen } from '@testing-library/react';
import { type ReactElement } from 'react';
import { describe, expect, it, vi } from 'vitest';

import { builtinCatalogue, type NodeDoc, portLook, readNodeJson } from '@/model';
import { createShellServices, memoryPrefsBackend, Prefs, ShellProvider } from '@/shell';
import { createStudioStore } from '@/state';

import { NodeCard, type NodeCardProps } from './NodeCard';
import { nodeGeometry } from './nodeGeometry';
import { PortHandle } from './PortHandle';

function withServices(ui: ReactElement): ReactElement {
  const services = createShellServices({
    store: createStudioStore(),
    prefs: new Prefs(memoryPrefsBackend()),
    connectionFactory: () => {
      throw new Error('no engine in component tests');
    },
  });
  return <ShellProvider services={services}>{ui}</ShellProvider>;
}

function docNode(id: string, ty: string, extra: Record<string, unknown> = {}): NodeDoc {
  const n = readNodeJson({ id, ty, label: null, params: {}, bypass: false, on_error: null, pos: [0, 0], ...extra });
  if (n === null) throw new Error('node does not parse');
  return n;
}

function cardProps(node: NodeDoc, over: Partial<NodeCardProps> = {}): NodeCardProps {
  const descriptor = builtinCatalogue().get(node.ty);
  return {
    graphId: 'g',
    node,
    descriptor,
    geometry: nodeGeometry(node, descriptor, [], 'full', false),
    types: null,
    diagnostics: [],
    lod: 'full',
    selected: false,
    primary: false,
    ghost: null,
    readOnly: false,
    connected: new Set(),
    drops: null,
    offsetX: 0,
    offsetY: 0,
    tabStop: true,
    pinned: false,
    busy: null,
    perf: null,
    onToggleBypass: () => undefined,
    ...over,
  };
}

const card = (): HTMLElement => {
  const el = document.querySelector<HTMLElement>('[aria-roledescription="node"]');
  if (el === null) throw new Error('no card');
  return el;
};

describe('NodeCard', () => {
  it('names the node, its category, ports and state for assistive tech', () => {
    render(withServices(<NodeCard {...cardProps(docNode('n1', 'lux.fx.hue_shift@1'), { selected: true })} />));
    const name = card().getAttribute('aria-label') ?? '';
    expect(name).toMatch(/^Hue shift, filter node, 1 input, 1 output, selected$/i);
    expect(card()).toHaveAttribute('role', 'group');
    expect(card()).toHaveAttribute('tabindex', '0');
    expect(screen.getByRole('button', { name: /^In input, / })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /^Out output, / })).toBeInTheDocument();
  });

  it('toggles bypass through its button, and the name says when it is bypassed', () => {
    const onToggle = vi.fn();
    const { rerender } = render(
      withServices(<NodeCard {...cardProps(docNode('n1', 'lux.fx.brightness@1'), { onToggleBypass: onToggle })} />),
    );
    fireEvent.click(screen.getByRole('button', { name: 'Bypass Brightness' }));
    expect(onToggle).toHaveBeenCalledWith('n1', true);
    rerender(
      withServices(
        <NodeCard
          {...cardProps(docNode('n1', 'lux.fx.brightness@1', { bypass: true }), { onToggleBypass: onToggle })}
        />,
      ),
    );
    expect(card().getAttribute('aria-label')).toMatch(/bypassed/);
    fireEvent.click(screen.getByRole('button', { name: 'Enable Brightness' }));
    expect(onToggle).toHaveBeenLastCalledWith('n1', false);
  });

  it('marks pending ghosts and unknown types without dropping the node', () => {
    render(withServices(<NodeCard {...cardProps(docNode('n9', 'acme.custom@3'), { ghost: 'create' })} />));
    expect(card().getAttribute('aria-label')).toMatch(/acme\.custom@3/);
    expect(card().getAttribute('aria-label')).toMatch(/pending/);
    expect(card()).toHaveAttribute('data-ghost', 'create');
  });
});

describe('PortHandle', () => {
  it('speaks label, direction, type, connection and drop class', () => {
    const look = portLook('Frame');
    render(
      <PortHandle
        nodeId="n1"
        port={{ dir: 'in', key: 'in' }}
        label="In"
        look={look}
        connected={false}
        drop={{ kind: 'exact' }}
        x={0}
        y={10}
        required
        connectedTo={null}
      />,
    );
    const b = screen.getByRole('button');
    expect(b.getAttribute('aria-label')).toMatch(new RegExp(`^In input, ${look.spoken}, required, not connected`));
    expect(b).toHaveAttribute('data-port', 'n1|in|in');
    expect(b).toHaveAttribute('data-required', 'true');
    expect(b).toHaveAttribute('data-drop', 'exact');
    expect(b).toHaveAttribute('tabindex', '-1');
  });

  it('names the wire it is connected to', () => {
    render(
      <PortHandle
        nodeId="n2"
        port={{ dir: 'out', key: 'out' }}
        label="Out"
        look={portLook('Frame')}
        connected
        drop={null}
        x={0}
        y={0}
        connectedTo="Blur In"
      />,
    );
    expect(screen.getByRole('button').getAttribute('aria-label')).toMatch(/^Out output, .*, connected to Blur In$/);
  });
});
