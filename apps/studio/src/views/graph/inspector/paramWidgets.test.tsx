import { act, fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { type ParamSpec } from '@/gen/nodes';
import { type Json, widgetKind } from '@/model';

import { ParamWidget, TEXT_COMMIT_MS } from './paramWidgets';

function mount(spec: ParamSpec, value: Json, label = 'Amount') {
  const calls = {
    change: vi.fn<(v: Json) => void>(),
    commit: vi.fn<(v: Json) => void>(),
    start: vi.fn<() => void>(),
    end: vi.fn<(commit: boolean) => void>(),
  };
  render(
    <ParamWidget
      kind={widgetKind(spec)}
      spec={spec}
      label={label}
      value={value}
      disabled={false}
      onGestureStart={calls.start}
      onChange={calls.change}
      onGestureEnd={calls.end}
      onCommit={calls.commit}
    />,
  );
  return calls;
}

describe('ParamWidget (keyboard paths, 07 §8.7)', () => {
  it('float: the knob steps with the arrow keys inside the spec range', () => {
    const c = mount({ kind: 'float', min: 0, max: 1, default: 0.5, unit: '' }, 0.5);
    const knob = screen.getByRole('slider', { name: 'Amount' });
    fireEvent.keyDown(knob, { key: 'ArrowUp' });
    expect(c.change).toHaveBeenCalled();
    const v = c.change.mock.calls.at(-1)?.[0];
    expect(typeof v === 'number' && v > 0.5 && v <= 1).toBe(true);
  });

  it('angle: a dial plus a degrees field, without a 360° clamp on the field', () => {
    const c = mount({ kind: 'float', min: -720, max: 720, default: 0, unit: 'Degrees' }, 90, 'Rotation');
    const dial = screen.getByRole('slider', { name: 'Rotation' });
    expect(dial).toHaveAttribute('aria-valuemax', '720');
    fireEvent.keyDown(dial, { key: 'ArrowRight' });
    expect(c.change).toHaveBeenCalled();
    expect(screen.getAllByLabelText(/Rotation degrees/).length).toBeGreaterThan(0);
  });

  it('bool: a toggle commits on Space / click', () => {
    const c = mount({ kind: 'bool', default: false }, false, 'Invert');
    const toggle = screen.getByRole('button', { name: 'Invert' });
    expect(toggle).toHaveAttribute('aria-pressed', 'false');
    fireEvent.click(toggle);
    expect(c.commit).toHaveBeenCalledWith(true);
  });

  it('enum: a segmented control for few options commits the option key', () => {
    const c = mount(
      {
        kind: 'enum',
        default: 0,
        options: [
          { key: 'x', label: 'Stage X' },
          { key: 'y', label: 'Stage Y' },
        ],
      },
      'x',
      'Coordinate',
    );
    fireEvent.click(screen.getByRole('radio', { name: 'Stage Y' }));
    expect(c.commit).toHaveBeenCalledWith('y');
  });

  it('color: the swatch names the HDR colour and opens the wheel popover', () => {
    mount({ kind: 'color', default: [1, 1, 1, 0], alpha: 1 }, [4, 0, 0, 0.5], 'Tint');
    const swatch = screen.getByRole('button', { name: /^Tint: .*white 0\.5/ });
    expect(swatch).toHaveAttribute('aria-expanded', 'false');
    fireEvent.click(swatch);
    expect(swatch).toHaveAttribute('aria-expanded', 'true');
    expect(screen.getByRole('slider', { name: /Lightness/i })).toBeInTheDocument();
  });

  it('seed: reroll commits a new seed', () => {
    const c = mount({ kind: 'seed' }, 7, 'Seed');
    fireEvent.click(screen.getByRole('button', { name: 'Reroll Seed' }));
    expect(c.commit).toHaveBeenCalledTimes(1);
    expect(typeof c.commit.mock.calls[0]?.[0]).toBe('number');
  });

  it('text: commits after the typing pause, once', () => {
    vi.useFakeTimers();
    try {
      const c = mount({ kind: 'text', default: '' }, 'a', 'Name');
      const box = screen.getByRole('textbox', { name: 'Name' });
      fireEvent.change(box, { target: { value: 'ab' } });
      expect(c.commit).not.toHaveBeenCalled();
      act(() => {
        vi.advanceTimersByTime(TEXT_COMMIT_MS + 1);
      });
      expect(c.commit).toHaveBeenCalledWith('ab');
    } finally {
      vi.useRealTimers();
    }
  });

  it('vec: one labelled field per axis in a group', () => {
    mount({ kind: 'vec', n: 3, default: [0, 0, 0], unit: '' }, [1, 2, 3], 'Offset');
    expect(screen.getByRole('group', { name: 'Offset' })).toBeInTheDocument();
    expect(screen.getAllByLabelText(/Offset [XYZ]/).length).toBeGreaterThanOrEqual(3);
  });
});
