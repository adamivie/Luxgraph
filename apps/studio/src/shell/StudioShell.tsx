import { Link } from '@/router';
import { useStudio, WORKSPACE_MODES, type WorkspaceMode } from '@/state';

import * as css from './shell.css';

const MODE_LABELS: Record<WorkspaceMode, string> = {
  stage: 'Stage',
  content: 'Content',
  perform: 'Perform',
  arrange: 'Arrange',
  output: 'Output',
  show: 'Show',
};

/**
 * Workspace frame (07 §6.1): top bar with mode tabs over the mode's main view.
 * Owner: shell agent — panels, docking, status bar and safety cluster land here.
 */
export function StudioShell() {
  const mode = useStudio((s) => s.ui.mode);
  const setMode = useStudio((s) => s.setMode);
  return (
    <div className={css.root}>
      <header className={css.topBar}>
        <span className={css.brand}>LuxGraph</span>
        <nav aria-label="Workspace modes">
          <div role="tablist" className={css.tabs}>
            {WORKSPACE_MODES.map((m) => (
              <button
                key={m}
                type="button"
                role="tab"
                id={`mode-tab-${m}`}
                aria-selected={m === mode}
                aria-controls="workspace-main"
                className={css.tab}
                onClick={() => {
                  setMode(m);
                }}
              >
                {MODE_LABELS[m]}
              </button>
            ))}
          </div>
        </nav>
        <span className={css.spacer} />
        <Link to="/design">Design system</Link>
      </header>
      <main id="workspace-main" role="tabpanel" aria-labelledby={`mode-tab-${mode}`} className={css.main}>
        {MODE_LABELS[mode]}
      </main>
    </div>
  );
}
