/**
 * "Reveal" an entity from anywhere (palette, browser, diagnostics): switch to
 * the mode that shows it, select it, and move keyboard focus to its control
 * once the view has rendered.
 */

import { useCallback } from 'react';

import { useNavigate } from '@/router';

import { MODES } from './modes/modes';
import { type SelRef, useServices } from './services';

export type RevealTarget = SelRef | { readonly k: 'param'; readonly track: string; readonly path: string };

/** Focus key of an element (`data-focus-key`), used to find it after navigation. */
export function focusKeyOf(t: RevealTarget): string {
  return t.k === 'param' ? `param:${t.path}` : `${t.k}:${t.id}`;
}

/** Focuses the element (or its first slider/button) with `data-focus-key=key`, retrying for a few frames. */
export function focusWhenReady(key: string, frames = 10): void {
  const attempt = (left: number): void => {
    const el = document.querySelector<HTMLElement>(`[data-focus-key=${JSON.stringify(key)}]`);
    if (el !== null) {
      const inner = el.matches('[tabindex], button, input, a[href]')
        ? el
        : el.querySelector<HTMLElement>('[role="slider"], button, input, [tabindex="0"]');
      const target = inner ?? el;
      target.focus({ preventScroll: true });
      // jsdom has no layout: scrollIntoView is optional there.
      if (typeof target.scrollIntoView === 'function') target.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      return;
    }
    if (left > 0)
      requestAnimationFrame(() => {
        attempt(left - 1);
      });
  };
  requestAnimationFrame(() => {
    attempt(frames);
  });
}

export function useReveal(): (t: RevealTarget) => void {
  const { ui } = useServices();
  const navigate = useNavigate();
  return useCallback(
    (t) => {
      switch (t.k) {
        case 'track':
        case 'param':
          navigate(MODES.perform.path);
          ui.getState().select({ k: 'track', id: t.k === 'track' ? t.id : t.track });
          break;
        case 'controller':
        case 'port':
          navigate(MODES.output.path);
          ui.getState().select(t);
          break;
        case 'bus':
          navigate(MODES.perform.path);
          ui.getState().select(t);
          break;
        case 'prop':
        case 'group':
        case 'assembly':
        case 'subprop':
        case 'canvas':
        case 'scenery':
        case 'view':
        case 'selection':
          navigate(MODES.stage.path);
          ui.getState().select(t);
          break;
        case 'graph':
        case 'node':
          navigate(MODES.content.path);
          ui.getState().select(t);
          break;
      }
      focusWhenReady(focusKeyOf(t));
    },
    [navigate, ui],
  );
}
