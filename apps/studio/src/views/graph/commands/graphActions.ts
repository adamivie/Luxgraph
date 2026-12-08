/**
 * Node editor actions in the shell command registry (07 §6.4: palette,
 * menus, shortcuts) and their default keys (07 §22.2 graph group):
 *
 * | Action | Keys |
 * |---|---|
 * | Add node (palette) | Tab, double-click, Space while dragging a wire |
 * | Delete / delete with reconnect | Delete, Backspace / Mod+Backspace |
 * | Copy / cut / paste / duplicate | Mod+C / Mod+X / Mod+V / Mod+D |
 * | Select all / none | Mod+A / Escape |
 * | Bypass / mute selected | B / Shift+M |
 * | Frame selection / all | F / Shift+F (Home) |
 * | Group into subgraph / explode | Mod+G / Mod+Shift+G |
 * | Enter / exit subgraph | Enter / Backspace or Escape at empty selection |
 * | Toggle minimap / snap | M / Shift+S |
 * | Pin thumbnail | P on a node |
 * | Nudge selection | arrows (Shift = 10×) |
 * | Focus next/previous node, port | Tab-free arrows on the canvas, `[` / `]` ports |
 * | Undo / redo | shell (Mod+Z / Mod+Shift+Z): engine `undo`/`redo` |
 *
 * Every action has a label and an `enabled` reason, so disabled actions say
 * why (read-only linked graph, show lock, nothing selected).
 *
 * Owner: canvas agent.
 */

import { type ShellServices } from '@/shell';

import { type GraphEditorStore } from '../graphEditorStore';

/** Registers the graph actions; returns the disposer. */
export function registerGraphActions(_services: ShellServices, _store: GraphEditorStore): () => void {
  throw new Error('owner: canvas agent');
}
