import { type KeyboardEvent, useEffect, useId, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import { displayChord } from '../commands/keys';
import { pushRecent } from '../commands/fuzzy';
import { getActionCtx, runAction, useActionCtx, useEnablementKey, useRegistryVersion } from '../commands/useActions';
import { useControllers, useTracks } from '../engine/useDoc';
import { PREF_KEYS, parseStringList } from '../prefs/prefs';
import { useReveal } from '../reveal';
import { useServices, useShellUi } from '../services';
import { collectItems, type PaletteItem, rankItems, type RankedItem } from './items';
import * as css from './palette.css';

const KIND_GLYPH: Readonly<Record<PaletteItem['kind'], string>> = {
  action: '›',
  track: '♪',
  controller: '⇄',
  param: '#',
};

const KIND_NAME: Readonly<Record<PaletteItem['kind'], string>> = {
  action: 'Action',
  track: 'Track',
  controller: 'Controller',
  param: 'Parameter',
};

function Highlighted({ text, indices }: { text: string; indices: readonly number[] }) {
  if (indices.length === 0) return <>{text}</>;
  const set = new Set(indices);
  const parts: { s: string; hit: boolean }[] = [];
  for (let i = 0; i < text.length; i++) {
    const hit = set.has(i);
    const last = parts[parts.length - 1];
    if (last?.hit === hit) last.s += text[i] ?? '';
    else parts.push({ s: text[i] ?? '', hit });
  }
  return (
    <>
      {parts.map((p, i) =>
        p.hit ? (
          <mark key={i} className={css.mark}>
            {p.s}
          </mark>
        ) : (
          <span key={i}>{p.s}</span>
        ),
      )}
    </>
  );
}

/**
 * Search palette (07 §6.4, `Ctrl+K`): one fuzzy box over actions, tracks,
 * controllers and parameters. WAI-ARIA combobox with a listbox popup;
 * Up/Down move, Enter runs, Escape closes. Recently used items rank first.
 */
export function CommandPalette() {
  const open = useShellUi((s) => s.paletteOpen);
  if (!open) return null;
  return <PaletteDialog />;
}

function PaletteDialog() {
  const services = useServices();
  const { registry, prefs, ui, platform } = services;
  const seed = useShellUi((s) => s.paletteSeed);
  const ctx = useActionCtx();
  const version = useRegistryVersion();
  const enablement = useEnablementKey();
  const tracks = useTracks();
  const controllers = useControllers();
  const reveal = useReveal();
  const [query, setQuery] = useState(seed);
  const [active, setActive] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLUListElement>(null);
  const listId = useId();
  const optionId = (i: number): string => `${listId}-opt-${String(i)}`;
  const previousFocus = useRef<HTMLElement | null>(null);

  const recent = prefs.get(PREF_KEYS.paletteRecent, parseStringList, []);
  // A fresh registry handle per `version` re-collects when actions or bindings change, and per
  // `enablement` when an action turns on or off while the palette is open (an edit settling).
  const registryAt = useMemo(() => ({ registry, version, enablement }), [registry, version, enablement]);
  const items = useMemo(
    () => collectItems({ registry: registryAt.registry, ctx, tracks, controllers }),
    [registryAt, ctx, tracks, controllers],
  );
  const ranked: RankedItem[] = useMemo(
    () => rankItems(items, query, ctx.mode, recent),
    [items, query, ctx.mode, recent],
  );
  const current = Math.min(active, Math.max(ranked.length - 1, 0));

  useEffect(() => {
    previousFocus.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    inputRef.current?.focus();
    return () => {
      const prev = previousFocus.current;
      // Restore focus unless the chosen item moved it somewhere on purpose.
      if (prev?.isConnected === true && (document.activeElement === document.body || document.activeElement === null)) {
        prev.focus({ preventScroll: true });
      }
    };
  }, []);

  useEffect(() => {
    const el = document.getElementById(optionId(current));
    if (el !== null && typeof el.scrollIntoView === 'function') el.scrollIntoView({ block: 'nearest' });
  });

  const close = (): void => {
    ui.getState().closePalette();
  };

  const choose = (r: RankedItem | undefined): void => {
    if (r === undefined || r.item.disabled) return;
    // Enablement as of now, not as of the last render: the state a `when` reads can change between.
    if (r.item.target.t === 'action' && !registry.isEnabled(r.item.target.id, getActionCtx(services))) return;
    prefs.set(PREF_KEYS.paletteRecent, pushRecent(recent, r.item.key));
    close();
    const t = r.item.target;
    switch (t.t) {
      case 'action':
        void runAction(services, t.id);
        return;
      case 'track':
        reveal({ k: 'track', id: t.id });
        return;
      case 'controller':
        reveal({ k: 'controller', id: t.id });
        return;
      case 'param':
        reveal({ k: 'param', track: t.track, path: t.path });
        return;
    }
  };

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>): void => {
    switch (e.key) {
      case 'ArrowDown':
        e.preventDefault();
        setActive(ranked.length === 0 ? 0 : (current + 1) % ranked.length);
        return;
      case 'ArrowUp':
        e.preventDefault();
        setActive(ranked.length === 0 ? 0 : (current - 1 + ranked.length) % ranked.length);
        return;
      case 'PageDown':
        e.preventDefault();
        setActive(Math.min(current + 8, Math.max(ranked.length - 1, 0)));
        return;
      case 'PageUp':
        e.preventDefault();
        setActive(Math.max(current - 8, 0));
        return;
      case 'Enter':
        e.preventDefault();
        choose(ranked[current]);
        return;
      case 'Escape':
        e.preventDefault();
        e.stopPropagation();
        close();
        return;
      default:
        return;
    }
  };

  return createPortal(
    <div
      className={css.scrim}
      onPointerDown={(e) => {
        if (e.target === e.currentTarget) close();
      }}
    >
      <div role="dialog" aria-modal="true" aria-label="Search palette" className={css.panel}>
        <div className={css.inputRow}>
          <span className={css.glyph} aria-hidden="true">
            ⌕
          </span>
          <input
            ref={inputRef}
            className={css.input}
            role="combobox"
            aria-label="Search commands, tracks and parameters"
            aria-expanded="true"
            aria-controls={listId}
            aria-autocomplete="list"
            aria-activedescendant={ranked.length > 0 ? optionId(current) : undefined}
            placeholder="Type a command, track or parameter…  ( > actions · @ entities · # params · / paths )"
            spellCheck={false}
            autoComplete="off"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setActive(0);
            }}
            onKeyDown={onKeyDown}
          />
        </div>
        {ranked.length === 0 ? (
          <div className={css.empty} role="status">
            No matches for “{query.trim()}”.
          </div>
        ) : (
          <ul ref={listRef} id={listId} role="listbox" aria-label="Results" className={css.listbox}>
            {ranked.map((r, i) => (
              <li
                key={r.item.key}
                id={optionId(i)}
                role="option"
                aria-selected={i === current}
                aria-disabled={r.item.disabled || undefined}
                className={css.option}
                onPointerMove={() => {
                  if (i !== current) setActive(i);
                }}
                onClick={() => {
                  choose(r);
                }}
              >
                <span className={css.kindGlyph} aria-hidden="true">
                  {KIND_GLYPH[r.item.kind]}
                </span>
                <span className={css.label}>
                  <Highlighted text={r.item.label} indices={r.indices} />
                  <span className={css.breadcrumb}>
                    {KIND_NAME[r.item.kind]} · {r.item.breadcrumb}
                    {r.item.disabled ? ' · unavailable now' : ''}
                  </span>
                </span>
                {r.item.chord !== undefined && (
                  <kbd className={css.breadcrumb}>{displayChord(r.item.chord, platform)}</kbd>
                )}
              </li>
            ))}
          </ul>
        )}
        <div className={css.hint} aria-hidden="true">
          <span>↑↓ move</span>
          <span>↩ run</span>
          <span>Esc close</span>
          <span>{'>'} actions</span>
          <span>@ tracks & controllers</span>
          <span># parameters</span>
        </div>
      </div>
    </div>,
    document.body,
  );
}
