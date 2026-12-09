import { describe, expect, it } from 'vitest';

import { createStudioStore } from '@/state';

import { followDocument } from './graphContext';
import { createGraphEditorStore } from './graphEditorStore';

describe('the canvas follows the document it names (C1 §6.9)', () => {
  it('a project reopen clears the selection, hover, pins and the focused instance', () => {
    const app = createStudioStore();
    const editor = createGraphEditorStore();
    followDocument(app, editor);
    editor.getState().open({ root: 'g1', chain: [] });
    editor.getState().select({ nodes: ['n1', 'n2'], edges: ['e1'] }, 'replace', 'n2');
    editor.getState().togglePinned('n1');
    editor.getState().setHover('n1', null, 5);
    editor.getState().setFocusedInstance({ kind: 'insert', insert: 'i1' });

    app.getState().noteDocReset('project_open');

    const s = editor.getState();
    expect(s.selection.nodes.size).toBe(0);
    expect(s.selection.edges.size).toBe(0);
    expect(s.selection.primary).toBeNull();
    expect(s.pinned.size).toBe(0);
    expect(s.hoverNode).toBeNull();
    expect(s.focusedInstance).toEqual({ kind: 'auto' });
    // The target stays (the mode handles a target the new document lacks).
    expect(s.target).toEqual({ root: 'g1', chain: [] });
  });

  it('a lag resync of the same document keeps the selection', () => {
    const app = createStudioStore();
    const editor = createGraphEditorStore();
    followDocument(app, editor);
    editor.getState().select({ nodes: ['n1'] }, 'replace', 'n1');
    app.getState().noteDocReset('lag');
    expect([...editor.getState().selection.nodes]).toEqual(['n1']);
  });
});
