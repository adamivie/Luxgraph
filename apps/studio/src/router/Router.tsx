import {
  createContext,
  type AnchorHTMLAttributes,
  type MouseEvent,
  type ReactNode,
  useCallback,
  useContext,
  useSyncExternalStore,
} from 'react';

import { normalizePath, type RouterHistory } from './history';

const HistoryContext = createContext<RouterHistory | null>(null);

export function RouterProvider({ history, children }: { history: RouterHistory; children: ReactNode }) {
  return <HistoryContext value={history}>{children}</HistoryContext>;
}

function useHistory(): RouterHistory {
  const history = useContext(HistoryContext);
  if (history === null) throw new Error('Router hooks must be used inside <RouterProvider>.');
  return history;
}

/** Current app-relative path; re-renders on navigation. */
export function usePathname(): string {
  const history = useHistory();
  return useSyncExternalStore(history.subscribe, history.getPath, history.getPath);
}

export type Navigate = (path: string, options?: { replace?: boolean }) => void;

export function useNavigate(): Navigate {
  const history = useHistory();
  return useCallback<Navigate>(
    (path, options) => {
      if (normalizePath(path) === history.getPath() && options?.replace !== true) return;
      if (options?.replace === true) history.replace(path);
      else history.push(path);
    },
    [history],
  );
}

export type LinkProps = Omit<AnchorHTMLAttributes<HTMLAnchorElement>, 'href'> & { to: string };

/**
 * In-app link: a real `<a href>` (open-in-new-tab and accessibility work) whose
 * plain left clicks navigate without a page load.
 */
export function Link({ to, onClick, target, ...rest }: LinkProps) {
  const navigate = useNavigate();
  const handleClick = (event: MouseEvent<HTMLAnchorElement>): void => {
    onClick?.(event);
    if (
      event.defaultPrevented ||
      event.button !== 0 ||
      event.metaKey ||
      event.ctrlKey ||
      event.shiftKey ||
      event.altKey ||
      (target !== undefined && target !== '_self')
    ) {
      return;
    }
    event.preventDefault();
    navigate(to);
  };
  return <a href={to} target={target} onClick={handleClick} {...rest} />;
}
