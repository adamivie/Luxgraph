/**
 * Graph picker (per-track / per-clip graph selection, B2 brief): a listbox
 * of the project's graphs grouped by where they play (tracks and clip slots
 * from the mixer read model, insert effects, library graphs, unused), with
 * search. Choosing an entry opens the graph with that owner as the focused
 * instance (`graphNavigation.openGraph`).
 *
 * ARIA: a combobox-style search field driving a grouped listbox
 * (`aria-activedescendant`); ↑/↓ move, Enter opens, Escape closes.
 *
 * Owner: panels agent.
 */

import { type KeyboardEvent, type ReactElement, useId, useMemo, useRef, useState } from 'react';
import { useStore } from 'zustand';

import { Dialog, useServices } from '@/shell';

import { type GraphPlace, graphPlaces, openGraphIn, PLACE_GROUP_LABELS } from './graphNavigation';
import * as css from './graphPanels.css';

export interface GraphPickerProps {
  readonly onClose: () => void;
}

const GROUP_ORDER: readonly GraphPlace['group'][] = ['tracks', 'clips', 'inserts', 'library', 'unused'];

/** Places matching `query` (name, where, kind; case-insensitive, every word must match), in group order. */
export function filterPlaces(places: readonly GraphPlace[], query: string): readonly GraphPlace[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const hit = (p: GraphPlace): boolean => {
    const text = `${p.name} ${p.where} ${p.kind ?? ''}`.toLowerCase();
    return words.every((w) => text.includes(w));
  };
  return GROUP_ORDER.flatMap((g) => places.filter((p) => p.group === g && hit(p)));
}

export function GraphPicker({ onClose }: GraphPickerProps): ReactElement {
  const services = useServices();
  const view = useStore(services.store, (s) => s.doc.view);
  const places = useMemo(() => graphPlaces(view), [view]);
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const input = useRef<HTMLInputElement | null>(null);
  const listId = useId();
  const shown = filterPlaces(places, query);
  const current = Math.min(active, Math.max(0, shown.length - 1));
  const optionId = (i: number): string => `${listId}-o${String(i)}`;

  const choose = (p: GraphPlace | undefined): void => {
    if (p === undefined) return;
    openGraphIn(services, p.request);
    onClose();
  };

  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>): void => {
    if (e.key === 'ArrowDown') setActive(Math.min(shown.length - 1, current + 1));
    else if (e.key === 'ArrowUp') setActive(Math.max(0, current - 1));
    else if (e.key === 'Home') setActive(0);
    else if (e.key === 'End') setActive(shown.length - 1);
    else return;
    e.preventDefault();
  };

  return (
    <Dialog
      title="Open graph"
      description="Graphs by where they play. Opening one from a track or clip shows that instance's thumbnails."
      onClose={onClose}
      initialFocus={input}
      onSubmit={() => {
        choose(shown[current]);
      }}
    >
      <div className={css.pickerBody}>
        <input
          ref={input}
          className={css.paletteSearch}
          role="combobox"
          aria-label="Search graphs"
          aria-expanded="true"
          aria-controls={listId}
          aria-autocomplete="list"
          aria-activedescendant={shown.length > 0 ? optionId(current) : undefined}
          placeholder="Search graphs, tracks, clips…"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setActive(0);
          }}
          onKeyDown={onKeyDown}
        />
        <ul id={listId} role="listbox" aria-label="Graphs" className={css.pickerList}>
          {shown.length === 0 && (
            <li role="presentation" className={css.paletteEmpty}>
              {places.length === 0 ? 'This project has no graphs yet.' : `No graph matches “${query}”.`}
            </li>
          )}
          {shown.map((p, i) => {
            const header = i === 0 || shown[i - 1]?.group !== p.group;
            return [
              header ? (
                <li key={`h:${p.group}`} role="presentation" className={css.pickerGroup}>
                  {PLACE_GROUP_LABELS[p.group]}
                </li>
              ) : null,
              <li
                key={`${p.group}:${p.graph}:${p.where}`}
                id={optionId(i)}
                role="option"
                aria-selected={i === current}
                className={css.pickerItem}
                onPointerMove={() => {
                  setActive(i);
                }}
                onClick={() => {
                  choose(p);
                }}
              >
                <span>{p.name}</span>
                <span className={css.pickerDetail}>{p.where === '' ? (p.kind ?? '') : p.where}</span>
              </li>,
            ];
          })}
        </ul>
      </div>
    </Dialog>
  );
}
