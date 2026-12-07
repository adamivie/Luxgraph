import '@/design';

import { createRoot } from 'react-dom/client';

import { createBrowserHistory } from '@/router';

import { App } from './App';

const container = document.getElementById('root');
if (container === null) throw new Error('index.html is missing #root');

createRoot(container).render(<App history={createBrowserHistory(import.meta.env.BASE_URL)} />);
