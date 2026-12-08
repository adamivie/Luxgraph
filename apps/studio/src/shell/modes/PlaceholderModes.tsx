/**
 * The shell's built-in mode views (07 §6.2, M1 table), shown when no editor
 * view is contributed for a mode (`@/routes` contributes Stage, Perform,
 * Output and Show from `@/views`). Each explains what the mode is, what the
 * open project already contains, and what arrives next.
 */

import { Button } from '@/design';

import { useRunAction } from '../commands/useActions';
import { useDocSummary, useGraphs, useHasDocument } from '../engine/useDoc';
import * as ui from '../ui.css';
import { EmptyState } from './EmptyState';

function Fact({ label, value }: { label: string; value: number | string }) {
  return (
    <span className={ui.fact}>
      {label}
      <span className={ui.factValue}>{value}</span>
    </span>
  );
}

export function StageMode() {
  const summary = useDocSummary();
  const hasDoc = useHasDocument();
  return (
    <EmptyState
      title="Stage"
      next="The 3D stage editor is not part of this build."
      actions={
        hasDoc ? (
          <div className={ui.factGrid}>
            <Fact label="Props" value={summary.props} />
            <Fact label="Controllers" value={summary.controllers} />
            <Fact label="Tracks" value={summary.tracks} />
          </div>
        ) : undefined
      }
    >
      Stage is where you lay out the physical rig: LED props, fixtures and the controllers that drive them.
    </EmptyState>
  );
}

export function ContentMode() {
  const graphs = useGraphs();
  const hasDoc = useHasDocument();
  return (
    <EmptyState
      title="Content"
      next="The node graph editor arrives in M1c part B; Perform already mixes these graphs live."
      actions={
        hasDoc ? (
          <div className={ui.factGrid}>
            <Fact label="Graphs" value={graphs.length} />
          </div>
        ) : undefined
      }
    >
      Content is where you build visuals as node graphs and preview them on the stage.
    </EmptyState>
  );
}

export function ArrangeMode() {
  return (
    <EmptyState title="Arrange" next="The clip launcher and timeline arrive after M1.">
      Arrange is where clips are sequenced into scenes and timelines for a show.
    </EmptyState>
  );
}

export function ShowMode() {
  const run = useRunAction();
  return (
    <EmptyState
      title="Show"
      next="The big-target show surface is not part of this build."
      actions={
        <Button
          onClick={() => {
            run('mode.perform');
          }}
        >
          Go to Perform
        </Button>
      }
    >
      Show mode is the distraction-free view used during a live show. Blackout and Panic stay in the top bar.
    </EmptyState>
  );
}
