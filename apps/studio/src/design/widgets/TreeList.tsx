import {
  type KeyboardEvent as ReactKeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type ReactNode,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';

import { glowFromCss } from '../glow/glow';
import { GlowChip } from '../glow/GlowChip';
import { glowInlineStyle } from '../glow/useGlow';
import { GLYPHS } from '../glyphs';
import { visuallyHidden } from '../recipes.css';
import { tokens } from '../tokens';
import * as css from './tree.css';
import { cx, flag, inlineVars } from './types';

export interface TreeItem {
  readonly id: string;
  readonly label: string;
  /** 0 for roots. Items are the flattened visible rows in display order. */
  readonly depth: number;
  readonly expandable: boolean;
  readonly expanded: boolean;
  /** Content colour for the row chip (`#rrggbb`), or null. */
  readonly color: string | null;
  readonly glyph?: string;
  readonly detail?: string;
  readonly locked?: boolean;
  readonly disabled?: boolean;
}

export interface TreeListProps {
  /** Accessible name of the tree. */
  readonly label: string;
  readonly items: readonly TreeItem[];
  readonly selected: ReadonlySet<string>;
  /** New selection (in display order) and its primary item. */
  readonly onSelect: (ids: readonly string[], primary: string | null) => void;
  readonly onToggle: (id: string) => void;
  /** Move `id` before `beforeId` (null = to the end). Drag and drop, or Alt+↑/↓. */
  readonly onReorder?: (id: string, beforeId: string | null) => void;
  /** Inline rename (F2 or double-click). */
  readonly onRename?: (id: string, name: string) => void;
  /** Context menu at viewport coordinates (right-click, Shift+F10, the Menu key). */
  readonly onContextMenu?: (id: string, x: number, y: number) => void;
  /** Row height in px. Default 26 (≥ Build target 24 px). */
  readonly rowHeight?: number;
  readonly className?: string;
}

/** Rows rendered beyond the viewport on each side. */
const OVERSCAN = 8;
/** Rows rendered when the viewport has no layout yet (first paint, jsdom). */
const UNMEASURED_ROWS = 40;
const TYPEAHEAD_MS = 500;

interface Structure {
  readonly parent: readonly number[];
  readonly posinset: readonly number[];
  readonly setsize: readonly number[];
}

/** Parent row, position and set size per row from the flattened depths (O(n)). */
export function treeStructure(items: readonly Pick<TreeItem, 'depth'>[]): Structure {
  const parent: number[] = [];
  const posinset: number[] = [];
  const group: number[][] = [];
  const levels: number[][] = [];
  items.forEach((item, i) => {
    const d = Math.max(0, item.depth);
    levels.length = Math.min(levels.length, d + 1);
    let members = levels[d];
    if (members === undefined) {
      members = [];
      levels[d] = members;
    }
    members.push(i);
    posinset.push(members.length);
    group.push(members);
    const up = d > 0 ? levels[d - 1] : undefined;
    parent.push(up === undefined ? -1 : (up[up.length - 1] ?? -1));
  });
  return { parent, posinset, setsize: group.map((g) => g.length) };
}

/**
 * Virtualised tree list (07 §9.7 props list; devices list): WAI-ARIA tree
 * (multi-select) with focus kept on the tree and the active row named by
 * `aria-activedescendant`, so virtualisation never drops focus. Arrows move
 * and select (Ctrl moves only, Shift extends), Left/Right collapse, expand and
 * walk the hierarchy, Home/End, Ctrl+A, Space / Ctrl+Space toggle, type-ahead,
 * F2 / double-click rename, Alt+↑/↓ or drag to reorder (with a drop
 * indicator), Shift+F10 for the context menu. Only visible rows are rendered
 * (10 k props at 60 fps).
 */
export function TreeList({
  label,
  items,
  selected,
  onSelect,
  onToggle,
  onReorder,
  onRename,
  onContextMenu,
  rowHeight = 26,
  className,
}: TreeListProps): ReactNode {
  const baseId = useId();
  const rowId = (id: string): string => `${baseId}-row-${id}`;
  const treeRef = useRef<HTMLDivElement>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewH, setViewH] = useState(0);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [renaming, setRenamingState] = useState<string | null>(null);
  /** Mirrors `renaming` synchronously, so Enter and the blur that follows commit once. */
  const renamingRef = useRef<string | null>(null);
  const setRenaming = (id: string | null): void => {
    renamingRef.current = id;
    setRenamingState(id);
  };
  const [drag, setDrag] = useState<{ id: string; over: string | null; before: boolean } | null>(null);
  const anchor = useRef<string | null>(null);
  const typeahead = useRef({ text: '', at: 0 });
  const glow = useMemo(() => glowFromCss(tokens.color.accent.ui, tokens.glow.level.active), []);

  const indexOf = useMemo(() => new Map(items.map((it, i) => [it.id, i])), [items]);
  const structure = useMemo(() => treeStructure(items), [items]);

  // The active row: the remembered one if still visible, else the first selected, else the first row.
  const active =
    activeId !== null && indexOf.has(activeId)
      ? activeId
      : (items.find((it) => selected.has(it.id))?.id ?? items[0]?.id ?? null);
  const activeIndex = active === null ? -1 : (indexOf.get(active) ?? -1);

  useLayoutEffect(() => {
    const el = treeRef.current;
    if (el === null) return undefined;
    const measure = (): void => {
      setViewH(el.clientHeight);
    };
    measure();
    if (typeof ResizeObserver !== 'function') return undefined;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => {
      ro.disconnect();
    };
  }, []);

  /** Scrolls row `i` into view (keyboard moves). */
  const reveal = (i: number): void => {
    const el = treeRef.current;
    if (el === null || i < 0) return;
    const top = i * rowHeight;
    if (top < el.scrollTop) el.scrollTop = top;
    else if (top + rowHeight > el.scrollTop + el.clientHeight) el.scrollTop = top + rowHeight - el.clientHeight;
    setScrollTop(el.scrollTop);
  };

  const ordered = (ids: Iterable<string>): string[] =>
    [...ids].filter((id) => indexOf.has(id)).sort((a, b) => (indexOf.get(a) ?? 0) - (indexOf.get(b) ?? 0));

  const range = (from: string, to: string): string[] => {
    const a = indexOf.get(from) ?? 0;
    const b = indexOf.get(to) ?? 0;
    const [lo, hi] = a <= b ? [a, b] : [b, a];
    return items.slice(lo, hi + 1).flatMap((it) => (it.disabled === true ? [] : [it.id]));
  };

  const selectOne = (id: string): void => {
    anchor.current = id;
    onSelect([id], id);
  };
  const toggleOne = (id: string): void => {
    anchor.current = id;
    const next = new Set(selected);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    const ids = ordered(next);
    onSelect(ids, next.has(id) ? id : (ids[0] ?? null));
  };
  const extendTo = (id: string): void => {
    const from = anchor.current !== null && indexOf.has(anchor.current) ? anchor.current : id;
    onSelect(range(from, id), id);
  };

  const focusRow = (i: number, mode: 'select' | 'move' | 'extend'): void => {
    const it = items[i];
    if (it === undefined) return;
    setActiveId(it.id);
    reveal(i);
    if (mode === 'select') selectOne(it.id);
    else if (mode === 'extend') extendTo(it.id);
  };

  const finishRename = (id: string, name: string | null): void => {
    if (renamingRef.current !== id) return;
    setRenaming(null);
    const item = items[indexOf.get(id) ?? -1];
    const trimmed = name?.trim() ?? '';
    if (item !== undefined && name !== null && trimmed !== '' && trimmed !== item.label) onRename?.(id, trimmed);
    treeRef.current?.focus({ preventScroll: true });
  };

  const openMenuAt = (id: string): void => {
    if (onContextMenu === undefined) return;
    const row = document.getElementById(rowId(id));
    const r = row?.getBoundingClientRect();
    onContextMenu(id, r === undefined ? 0 : r.left + 24, r === undefined ? 0 : r.bottom);
  };

  const reorderBy = (delta: -1 | 1): void => {
    if (onReorder === undefined || active === null || activeIndex < 0) return;
    if (delta < 0) {
      const prev = items[activeIndex - 1];
      if (prev !== undefined) onReorder(active, prev.id);
    } else {
      if (activeIndex + 1 >= items.length) return;
      onReorder(active, items[activeIndex + 2]?.id ?? null);
    }
  };

  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>): void => {
    if (renaming !== null || items.length === 0) return;
    const i = activeIndex < 0 ? 0 : activeIndex;
    const item = items[i];
    if (item === undefined) return;
    const mod = e.ctrlKey || e.metaKey;
    const mode: 'select' | 'move' | 'extend' = e.shiftKey ? 'extend' : mod ? 'move' : 'select';
    const handled = (): void => {
      e.preventDefault();
      e.stopPropagation();
    };
    switch (e.key) {
      case 'ArrowDown':
        handled();
        if (e.altKey) reorderBy(1);
        else focusRow(Math.min(items.length - 1, i + 1), mode);
        return;
      case 'ArrowUp':
        handled();
        if (e.altKey) reorderBy(-1);
        else focusRow(Math.max(0, i - 1), mode);
        return;
      case 'Home':
        handled();
        focusRow(0, mode);
        return;
      case 'End':
        handled();
        focusRow(items.length - 1, mode);
        return;
      case 'PageDown':
      case 'PageUp': {
        handled();
        const page = Math.max(1, Math.floor((treeRef.current?.clientHeight ?? rowHeight * 10) / rowHeight) - 1);
        const to = e.key === 'PageDown' ? Math.min(items.length - 1, i + page) : Math.max(0, i - page);
        focusRow(to, mode);
        return;
      }
      case 'ArrowRight':
        handled();
        if (item.expandable && !item.expanded) onToggle(item.id);
        else if (item.expandable && (items[i + 1]?.depth ?? -1) > item.depth) focusRow(i + 1, 'select');
        return;
      case 'ArrowLeft': {
        handled();
        if (item.expandable && item.expanded) onToggle(item.id);
        else {
          const p = structure.parent[i] ?? -1;
          if (p >= 0) focusRow(p, 'select');
        }
        return;
      }
      case ' ':
        handled();
        if (mod) toggleOne(item.id);
        else if (e.shiftKey) extendTo(item.id);
        else selectOne(item.id);
        return;
      case 'Enter':
        handled();
        selectOne(item.id);
        return;
      case 'F2':
        if (onRename !== undefined && item.locked !== true && item.disabled !== true) {
          handled();
          setRenaming(item.id);
        }
        return;
      case 'F10':
        if (e.shiftKey) {
          handled();
          openMenuAt(item.id);
        }
        return;
      case 'ContextMenu':
        handled();
        openMenuAt(item.id);
        return;
      default:
    }
    if (mod && e.key.toLowerCase() === 'a') {
      handled();
      const ids = items.flatMap((it) => (it.disabled === true ? [] : [it.id]));
      onSelect(ids, active);
      return;
    }
    if (e.key.length === 1 && !mod && !e.altKey && e.key !== ' ') {
      const now = e.timeStamp;
      const t = typeahead.current;
      t.text = now - t.at > TYPEAHEAD_MS ? e.key : t.text + e.key;
      t.at = now;
      // Repeating one character cycles through the rows starting with it.
      if (t.text === e.key.repeat(t.text.length)) t.text = e.key;
      const q = t.text.toLowerCase();
      const start = t.text.length === 1 ? i + 1 : i;
      for (let k = 0; k < items.length; k++) {
        const j = (start + k) % items.length;
        if (items[j]?.label.toLowerCase().startsWith(q) === true) {
          handled();
          focusRow(j, 'select');
          return;
        }
      }
    }
  };

  const onRowClick = (e: ReactMouseEvent, item: TreeItem): void => {
    setActiveId(item.id);
    if (item.disabled === true) return;
    if (e.shiftKey) extendTo(item.id);
    else if (e.ctrlKey || e.metaKey) toggleOne(item.id);
    else selectOne(item.id);
  };

  // Rows to render: the visible window plus overscan, and always the active row.
  const total = items.length;
  const first = viewH > 0 ? Math.max(0, Math.floor(scrollTop / rowHeight) - OVERSCAN) : 0;
  const last =
    viewH > 0
      ? Math.min(total - 1, Math.ceil((scrollTop + viewH) / rowHeight) + OVERSCAN)
      : Math.min(total - 1, UNMEASURED_ROWS - 1);
  const indices: number[] = [];
  for (let i = first; i <= last; i++) indices.push(i);
  if (activeIndex >= 0 && (activeIndex < first || activeIndex > last)) indices.push(activeIndex);

  // A drag that ended outside any row clears its indicator.
  useEffect(() => {
    if (drag === null) return undefined;
    const end = (): void => {
      setDrag(null);
    };
    window.addEventListener('dragend', end);
    return () => {
      window.removeEventListener('dragend', end);
    };
  }, [drag]);

  const dropTop =
    drag?.over === null || drag?.over === undefined
      ? null
      : ((indexOf.get(drag.over) ?? 0) + (drag.before ? 0 : 1)) * rowHeight;

  return (
    <div
      ref={treeRef}
      role="tree"
      aria-label={label}
      aria-multiselectable="true"
      aria-activedescendant={active === null ? undefined : rowId(active)}
      tabIndex={0}
      className={cx(css.tree, className)}
      style={glowInlineStyle(glow, inlineVars([[css.rowHeight, `${String(rowHeight)}px`]]))}
      onKeyDown={onKeyDown}
      onScroll={(e) => {
        setScrollTop(e.currentTarget.scrollTop);
      }}
    >
      <div className={css.spacer} style={{ height: `${String(total * rowHeight)}px` }}>
        {indices.map((i) => {
          const item = items[i];
          if (item === undefined) return null;
          const isSelected = selected.has(item.id);
          const isRenaming = renaming === item.id;
          const draggable = onReorder !== undefined && !isRenaming && item.locked !== true && item.disabled !== true;
          return (
            <div
              key={item.id}
              id={rowId(item.id)}
              role="treeitem"
              aria-level={item.depth + 1}
              aria-setsize={structure.setsize[i]}
              aria-posinset={structure.posinset[i]}
              aria-expanded={item.expandable ? item.expanded : undefined}
              aria-selected={isSelected}
              aria-disabled={item.disabled === true || undefined}
              aria-label={item.locked === true ? `${item.label} (locked)` : undefined}
              className={css.row}
              style={{ top: `${String(i * rowHeight)}px`, ...inlineVars([[css.depth, String(item.depth)]]) }}
              data-active={flag(item.id === active)}
              data-dragging={flag(drag?.id === item.id)}
              data-tree-id={item.id}
              draggable={draggable}
              onPointerDown={() => {
                treeRef.current?.focus({ preventScroll: true });
              }}
              onClick={(e) => {
                onRowClick(e, item);
              }}
              onDoubleClick={() => {
                if (onRename !== undefined && item.locked !== true && item.disabled !== true) setRenaming(item.id);
              }}
              onContextMenu={(e) => {
                if (onContextMenu === undefined) return;
                e.preventDefault();
                setActiveId(item.id);
                if (!isSelected) selectOne(item.id);
                onContextMenu(item.id, e.clientX, e.clientY);
              }}
              onDragStart={(e) => {
                e.dataTransfer.effectAllowed = 'move';
                e.dataTransfer.setData('text/plain', item.id);
                setDrag({ id: item.id, over: null, before: true });
              }}
              onDragOver={(e) => {
                if (drag === null || drag.id === item.id) return;
                e.preventDefault();
                e.dataTransfer.dropEffect = 'move';
                const r = e.currentTarget.getBoundingClientRect();
                const before = e.clientY < r.top + r.height / 2;
                if (drag.over !== item.id || drag.before !== before) setDrag({ ...drag, over: item.id, before });
              }}
              onDrop={(e) => {
                if (drag === null) return;
                e.preventDefault();
                const target = drag.before ? item.id : (items[i + 1]?.id ?? null);
                setDrag(null);
                if (target !== drag.id) onReorder?.(drag.id, target);
              }}
              onDragEnd={() => {
                setDrag(null);
              }}
            >
              {item.expandable ? (
                <button
                  type="button"
                  className={css.chevron}
                  tabIndex={-1}
                  aria-hidden="true"
                  onClick={(e) => {
                    e.stopPropagation();
                    setActiveId(item.id);
                    onToggle(item.id);
                  }}
                >
                  ▸
                </button>
              ) : (
                <span className={css.chevronSpacer} aria-hidden="true" />
              )}
              {item.color !== null && <GlowChip color={item.color} size={10} />}
              {item.glyph !== undefined && (
                <span className={css.glyph} aria-hidden="true">
                  {item.glyph}
                </span>
              )}
              {isRenaming ? (
                <input
                  className={css.rename}
                  aria-label={`Rename ${item.label}`}
                  defaultValue={item.label}
                  // Rename mode is entered deliberately (F2 / double-click).
                  autoFocus
                  onFocus={(e) => {
                    e.currentTarget.select();
                  }}
                  onClick={(e) => {
                    e.stopPropagation();
                  }}
                  onKeyDown={(e) => {
                    e.stopPropagation();
                    if (e.key === 'Enter') finishRename(item.id, e.currentTarget.value);
                    else if (e.key === 'Escape') finishRename(item.id, null);
                  }}
                  onBlur={(e) => {
                    finishRename(item.id, e.currentTarget.value);
                  }}
                />
              ) : (
                <span className={css.label}>{item.label}</span>
              )}
              {item.detail !== undefined && <span className={css.detail}>{item.detail}</span>}
              {item.locked === true && (
                <span className={css.lock} aria-hidden="true">
                  {GLYPHS.locked}
                </span>
              )}
            </div>
          );
        })}
        {dropTop !== null && (
          <div className={css.dropLine} style={{ top: `${String(dropTop)}px` }} aria-hidden="true" />
        )}
      </div>
      {items.length === 0 && <span className={visuallyHidden}>No items</span>}
    </div>
  );
}
