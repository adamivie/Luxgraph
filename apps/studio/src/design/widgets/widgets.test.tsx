import { act, fireEvent, render, screen } from '@testing-library/react';
import { useRef, useState } from 'react';
import { describe, expect, it, vi } from 'vitest';

import { GlassPopover } from '../glass/GlassPopover';
import { installDomStubs } from '../testing/domStubs';
import { tokens } from '../tokens';
import { Button, HoldButton, Toggle } from './Button';
import { ClipSlot } from './ClipSlot';
import { Fader } from './Fader';
import { Knob } from './Knob';
import { Tabs } from './Tabs';
import { ToastView } from './Toast';
import { Tooltip } from './Tooltip';
import { ValueField } from './ValueField';

installDomStubs();

const pct = (v: number): string => `${String(Math.round(v * 100))} %`;

function ControlledKnob(props: { readonly onChange?: (v: number) => void; readonly liveOverride?: boolean }) {
  const [v, setV] = useState(0.5);
  return (
    <Knob
      label="Hue"
      value={v}
      defaultValue={0.25}
      step={0.05}
      format={pct}
      liveOverride={props.liveOverride ?? false}
      onChange={(n) => {
        setV(n);
        props.onChange?.(n);
      }}
    />
  );
}

describe('Knob (ARIA slider)', () => {
  it('exposes role, name, range and value text', () => {
    render(<ControlledKnob liveOverride />);
    const s = screen.getByRole('slider', { name: 'Hue' });
    expect(s).toHaveAttribute('aria-valuemin', '0');
    expect(s).toHaveAttribute('aria-valuemax', '1');
    expect(s).toHaveAttribute('aria-valuenow', '0.5');
    expect(s.getAttribute('aria-valuetext')).toContain('50 %');
    expect(s.getAttribute('aria-valuetext')).toContain('live override');
  });

  it('steps with arrows / PageUp / Home / End and resets on double-click', () => {
    render(<ControlledKnob />);
    const s = screen.getByRole('slider', { name: 'Hue' });
    fireEvent.keyDown(s, { key: 'ArrowUp' });
    expect(s).toHaveAttribute('aria-valuenow', '0.55');
    fireEvent.keyDown(s, { key: 'ArrowDown' });
    fireEvent.keyDown(s, { key: 'ArrowLeft' });
    expect(s).toHaveAttribute('aria-valuenow', '0.45');
    fireEvent.keyDown(s, { key: 'End' });
    expect(s).toHaveAttribute('aria-valuenow', '1');
    fireEvent.keyDown(s, { key: 'Home' });
    expect(s).toHaveAttribute('aria-valuenow', '0');
    fireEvent.keyDown(s, { key: 'PageUp' });
    expect(Number(s.getAttribute('aria-valuenow'))).toBeCloseTo(0.5, 9);
    fireEvent.doubleClick(s);
    expect(s).toHaveAttribute('aria-valuenow', '0.25');
  });

  it('wraps each keyboard step in a gesture', () => {
    const start = vi.fn();
    const end = vi.fn();
    render(<Knob label="Gain" value={0.5} onChange={() => undefined} onGestureStart={start} onGestureEnd={end} />);
    fireEvent.keyDown(screen.getByRole('slider', { name: 'Gain' }), { key: 'ArrowUp' });
    expect(start).toHaveBeenCalledTimes(1);
    expect(end).toHaveBeenCalledWith(true);
  });

  it('is not focusable and ignores keys when disabled', () => {
    const onChange = vi.fn();
    render(<Knob label="Off" value={0.5} disabled onChange={onChange} />);
    const s = screen.getByRole('slider', { name: 'Off' });
    expect(s).toHaveAttribute('tabindex', '-1');
    expect(s).toHaveAttribute('aria-disabled', 'true');
    fireEvent.keyDown(s, { key: 'ArrowUp' });
    expect(onChange).not.toHaveBeenCalled();
  });
});

describe('Fader', () => {
  it('is a vertical or horizontal slider with keyboard steps and a ghost description', () => {
    const onChange = vi.fn();
    const { rerender } = render(
      <Fader label="Master" value={0.5} step={0.1} format={pct} ghostValue={0.3} onChange={onChange} />,
    );
    const s = screen.getByRole('slider', { name: 'Master' });
    expect(s).toHaveAttribute('aria-orientation', 'vertical');
    expect(s.getAttribute('aria-valuetext')).toBe('50 %, hardware at 30 %');
    fireEvent.keyDown(s, { key: 'ArrowRight' });
    expect(onChange).toHaveBeenLastCalledWith(0.6);
    rerender(<Fader label="Master" value={0.5} orientation="horizontal" onChange={onChange} />);
    expect(screen.getByRole('slider', { name: 'Master' })).toHaveAttribute('aria-orientation', 'horizontal');
  });

  it('keeps the drag scale of its pointerdown when its length changes mid-drag', () => {
    // A banner leaving or a panel resizing grows the fader while the pointer is down: the
    // distance already dragged keeps its meaning, so a full-length drag still reaches the end.
    function Resizable(props: { readonly length: number }) {
      const [v, setV] = useState(1);
      return <Fader label="Master" value={v} length={props.length} onChange={setV} />;
    }
    const { rerender } = render(<Resizable length={100} />);
    const s = screen.getByRole('slider', { name: 'Master' });
    const cap = s.querySelector('[data-part="cap"]') ?? s;
    fireEvent.pointerDown(cap, { button: 0, pointerId: 1, clientY: 0 });
    fireEvent.pointerMove(s, { pointerId: 1, clientY: 50 });
    expect(Number(s.getAttribute('aria-valuenow'))).toBeCloseTo(0.5, 6);
    rerender(<Resizable length={140} />);
    fireEvent.pointerMove(s, { pointerId: 1, clientY: 60 });
    expect(Number(s.getAttribute('aria-valuenow'))).toBeCloseTo(0.4, 6);
    fireEvent.pointerMove(s, { pointerId: 1, clientY: 100 });
    expect(s).toHaveAttribute('aria-valuenow', '0');
    fireEvent.pointerUp(s, { pointerId: 1, clientY: 100 });
    // The next drag uses the new length.
    rerender(<Resizable length={140} />);
    fireEvent.pointerDown(cap, { button: 0, pointerId: 2, clientY: 100 });
    fireEvent.pointerMove(s, { pointerId: 2, clientY: 30 });
    expect(Number(s.getAttribute('aria-valuenow'))).toBeCloseTo(0.5, 6);
    fireEvent.pointerUp(s, { pointerId: 2, clientY: 30 });
  });
});

describe('caption (short visible text, full accessible name)', () => {
  it('Fader and Knob show the caption but keep the label as the slider name', () => {
    render(
      <>
        <Fader label="Rainbow chase opacity" caption="Opacity" value={1} onChange={vi.fn()} />
        <Knob label="Rainbow chase intensity" caption="Intensity" value={1} max={4} onChange={vi.fn()} />
      </>,
    );
    expect(screen.getByRole('slider', { name: 'Rainbow chase opacity' })).toBeInTheDocument();
    expect(screen.getByRole('slider', { name: 'Rainbow chase intensity' })).toBeInTheDocument();
    const opacity = screen.getByText('Opacity');
    expect(opacity).toHaveAttribute('aria-hidden', 'true');
    expect(opacity).toHaveAttribute('title', 'Rainbow chase opacity');
    expect(screen.getByText('Intensity')).toHaveAttribute('aria-hidden', 'true');
  });

  it('without a caption the label is the visible text', () => {
    render(<Fader label="Master" value={1} onChange={vi.fn()} />);
    const label = screen.getByText('Master');
    expect(label).not.toHaveAttribute('aria-hidden');
    expect(screen.getByRole('slider', { name: 'Master' })).toHaveAttribute('aria-labelledby', label.id);
  });
});

function ControlledField({ onChange }: { readonly onChange?: (v: number) => void }) {
  const [v, setV] = useState(250);
  return (
    <ValueField
      label="Fade time"
      unit="ms"
      value={v}
      min={0}
      max={10000}
      step={1}
      onChange={(n) => {
        setV(n);
        onChange?.(n);
      }}
    />
  );
}

describe('ValueField (spinbutton with units)', () => {
  it('shows the value with its unit and steps with arrows', () => {
    render(<ControlledField />);
    const f = screen.getByRole('spinbutton', { name: 'Fade time' });
    expect(f).toHaveAttribute('aria-valuetext', '250 ms');
    fireEvent.keyDown(f, { key: 'ArrowUp' });
    expect(f).toHaveAttribute('aria-valuenow', '251');
  });

  it('Enter opens typing; units convert; Enter commits and refocuses the field', () => {
    render(<ControlledField />);
    const f = screen.getByRole('spinbutton', { name: 'Fade time' });
    fireEvent.keyDown(f, { key: 'Enter' });
    const input = screen.getByRole('textbox', { name: 'Fade time value' });
    fireEvent.change(input, { target: { value: '1.5 s' } });
    fireEvent.keyDown(input, { key: 'Enter' });
    expect(screen.queryByRole('textbox')).toBeNull();
    expect(f).toHaveAttribute('aria-valuenow', '1500');
    expect(document.activeElement).toBe(f);
  });

  it('Escape cancels typing; invalid input is flagged and the value kept', () => {
    vi.useFakeTimers();
    try {
      const onChange = vi.fn();
      render(<ControlledField onChange={onChange} />);
      const f = screen.getByRole('spinbutton', { name: 'Fade time' });
      fireEvent.doubleClick(f);
      let input = screen.getByRole('textbox', { name: 'Fade time value' });
      fireEvent.change(input, { target: { value: '999' } });
      fireEvent.keyDown(input, { key: 'Escape' });
      expect(onChange).not.toHaveBeenCalled();
      fireEvent.keyDown(f, { key: 'Enter' });
      input = screen.getByRole('textbox', { name: 'Fade time value' });
      fireEvent.change(input, { target: { value: 'fast' } });
      fireEvent.keyDown(input, { key: 'Enter' });
      act(() => {
        vi.advanceTimersByTime(20);
      });
      expect(f).toHaveAttribute('aria-invalid', 'true');
      expect(f).toHaveAttribute('aria-valuenow', '250');
      act(() => {
        vi.advanceTimersByTime(1000);
      });
      expect(f).not.toHaveAttribute('aria-invalid');
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('Tabs', () => {
  type Id = 'a' | 'b' | 'c' | 'd';
  function Harness() {
    const [v, setV] = useState<Id>('a');
    return (
      <Tabs<Id>
        label="Workspace"
        idPrefix="t"
        value={v}
        onChange={setV}
        items={[
          { id: 'a', label: 'Stage' },
          { id: 'b', label: 'Content', disabled: true },
          { id: 'c', label: 'Perform' },
          { id: 'd', label: 'Output' },
        ]}
      />
    );
  }

  it('uses a roving tabindex, wraps, skips disabled tabs, supports Home/End', () => {
    render(<Harness />);
    const list = screen.getByRole('tablist', { name: 'Workspace' });
    const tab = (name: string) => screen.getByRole('tab', { name });
    expect(tab('Stage')).toHaveAttribute('aria-selected', 'true');
    expect(tab('Stage')).toHaveAttribute('tabindex', '0');
    expect(tab('Perform')).toHaveAttribute('tabindex', '-1');
    fireEvent.keyDown(list, { key: 'ArrowRight' });
    expect(tab('Perform')).toHaveAttribute('aria-selected', 'true');
    expect(document.activeElement).toBe(tab('Perform'));
    fireEvent.keyDown(list, { key: 'End' });
    expect(tab('Output')).toHaveAttribute('aria-selected', 'true');
    fireEvent.keyDown(list, { key: 'ArrowRight' });
    expect(tab('Stage')).toHaveAttribute('aria-selected', 'true');
    fireEvent.keyDown(list, { key: 'ArrowLeft' });
    expect(tab('Output')).toHaveAttribute('aria-selected', 'true');
    expect(tab('Content')).toHaveAttribute('aria-disabled', 'true');
  });
});

describe('Button / Toggle / HoldButton', () => {
  it('disabled buttons stay focusable but do not fire', () => {
    const onClick = vi.fn();
    render(
      <Button disabled onClick={onClick}>
        Go
      </Button>,
    );
    const b = screen.getByRole('button', { name: 'Go' });
    expect(b).toHaveAttribute('aria-disabled', 'true');
    expect(b).not.toHaveAttribute('disabled');
    fireEvent.click(b);
    expect(onClick).not.toHaveBeenCalled();
  });

  it('Toggle reports aria-pressed and flips', () => {
    const onPressed = vi.fn();
    render(
      <Toggle pressed={false} onPressedChange={onPressed}>
        Solo
      </Toggle>,
    );
    const b = screen.getByRole('button', { name: 'Solo' });
    expect(b).toHaveAttribute('aria-pressed', 'false');
    fireEvent.click(b);
    expect(onPressed).toHaveBeenCalledWith(true);
  });

  it('forwards its ref', () => {
    function Harness() {
      const ref = useRef<HTMLButtonElement>(null);
      return (
        <>
          <Button ref={ref}>Target</Button>
          <Button
            onClick={() => {
              ref.current?.focus();
            }}
          >
            Focus it
          </Button>
        </>
      );
    }
    render(<Harness />);
    fireEvent.click(screen.getByRole('button', { name: 'Focus it' }));
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Target' }));
  });

  it('HoldButton confirms only after the full hold (keyboard), early release cancels', () => {
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal('requestAnimationFrame', (cb: FrameRequestCallback) => frames.push(cb));
    vi.stubGlobal('cancelAnimationFrame', () => undefined);
    let t = 0;
    const flush = (to: number) => {
      t = to;
      act(() => {
        const run = frames.splice(0);
        for (const cb of run) cb(t);
      });
    };
    const onConfirm = vi.fn();
    render(
      <HoldButton onConfirm={onConfirm} now={() => t}>
        Blackout
      </HoldButton>,
    );
    const b = screen.getByRole('button', { name: 'Blackout' });
    fireEvent.keyDown(b, { key: ' ' });
    flush(400);
    fireEvent.keyUp(b, { key: ' ' });
    flush(900);
    expect(onConfirm).not.toHaveBeenCalled();
    t = 1000;
    fireEvent.keyDown(b, { key: 'Enter' });
    flush(1000 + tokens.timing.holdConfirmMs / 2);
    expect(onConfirm).not.toHaveBeenCalled();
    flush(1000 + tokens.timing.holdConfirmMs);
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });
});

describe('ClipSlot', () => {
  it('launches on pointer down (not click) and on Enter/Space', () => {
    const onLaunch = vi.fn();
    render(<ClipSlot state="stopped" name="Rainbow" color={tokens.color.content[0]} onLaunch={onLaunch} />);
    const pad = screen.getByRole('button', { name: /^Rainbow,\s?Stopped$/ });
    fireEvent.pointerDown(pad, { button: 0, pointerId: 1 });
    expect(onLaunch).toHaveBeenCalledTimes(1);
    fireEvent.click(pad);
    expect(onLaunch).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(pad, { key: 'Enter' });
    fireEvent.keyDown(pad, { key: ' ' });
    fireEvent.keyDown(pad, { key: ' ', repeat: true });
    expect(onLaunch).toHaveBeenCalledTimes(3);
  });

  it('names every state and does not launch when disabled', () => {
    const onLaunch = vi.fn();
    const { rerender } = render(<ClipSlot state="empty" hasStop onLaunch={onLaunch} />);
    expect(screen.getByRole('button', { name: 'Empty slot, stop track' })).toBeInTheDocument();
    rerender(<ClipSlot state="queued" name="Kick" color={tokens.color.content[2]} onLaunch={onLaunch} />);
    expect(screen.getByRole('button', { name: /^Kick,\s?Queued$/ })).toBeInTheDocument();
    rerender(<ClipSlot state="playing" name="Kick" color={tokens.color.content[2]} error onLaunch={onLaunch} />);
    expect(screen.getByRole('button', { name: /^Kick,\s?Playing,\s?graph failed$/ })).toBeInTheDocument();
    rerender(<ClipSlot state="stopped" name="Kick" color={tokens.color.content[2]} disabled onLaunch={onLaunch} />);
    const pad = screen.getByRole('button', { name: /Kick/ });
    fireEvent.pointerDown(pad, { button: 0, pointerId: 1 });
    fireEvent.keyDown(pad, { key: 'Enter' });
    expect(onLaunch).not.toHaveBeenCalled();
  });
});

describe('Tooltip', () => {
  it('shows after the hover delay, describes the trigger, Escape dismisses', () => {
    vi.useFakeTimers();
    try {
      render(
        <Tooltip content="Toggle side panels" shortcut="Ctrl+`">
          <button type="button">Panels</button>
        </Tooltip>,
      );
      const trigger = screen.getByRole('button', { name: 'Panels' });
      fireEvent.pointerOver(trigger);
      expect(screen.queryByRole('tooltip')).toBeNull();
      act(() => {
        vi.advanceTimersByTime(tokens.timing.tooltipDelayMs);
      });
      const tip = screen.getByRole('tooltip');
      expect(tip).toHaveTextContent('Toggle side panels');
      expect(tip.querySelector('kbd')).toHaveTextContent('Ctrl+`');
      expect(trigger.getAttribute('aria-describedby')).toBe(tip.id);
      fireEvent.keyDown(document, { key: 'Escape' });
      expect(screen.queryByRole('tooltip')).toBeNull();
      expect(trigger).not.toHaveAttribute('aria-describedby');
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('GlassPopover', () => {
  function Harness({ onClose }: { readonly onClose: (r: string) => void }) {
    const [open, setOpen] = useState(false);
    const anchor = useRef<HTMLButtonElement>(null);
    return (
      <>
        <button
          ref={anchor}
          type="button"
          onClick={() => {
            setOpen(true);
          }}
        >
          Open
        </button>
        <GlassPopover
          open={open}
          label="Clip options"
          anchorRef={anchor}
          onClose={(r) => {
            onClose(r);
            setOpen(false);
          }}
        >
          <button type="button">Rename</button>
        </GlassPopover>
      </>
    );
  }

  it('moves focus in, closes on Escape and returns focus to the anchor', () => {
    const onClose = vi.fn();
    render(<Harness onClose={onClose} />);
    const anchor = screen.getByRole('button', { name: 'Open' });
    fireEvent.click(anchor);
    expect(screen.getByRole('dialog', { name: 'Clip options' })).toBeInTheDocument();
    expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Rename' }));
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledWith('escape');
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(anchor);
  });

  it('closes on a press outside', () => {
    const onClose = vi.fn();
    render(<Harness onClose={onClose} />);
    fireEvent.click(screen.getByRole('button', { name: 'Open' }));
    fireEvent.pointerDown(document.body);
    expect(onClose).toHaveBeenCalledWith('outside');
  });
});

describe('ToastView', () => {
  it('runs the action and then dismisses the toast', () => {
    const order: string[] = [];
    render(
      <ToastView
        severity="info"
        message="Switched to low effects"
        action={{ label: 'Keep full effects', run: () => order.push('run') }}
        onDismiss={() => order.push('dismiss')}
      />,
    );
    fireEvent.click(screen.getByRole('button', { name: 'Keep full effects' }));
    expect(order).toEqual(['run', 'dismiss']);
  });
});
