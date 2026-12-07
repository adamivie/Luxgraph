import { Link } from '@/router';

export function NotFound({ path }: { path: string }) {
  return (
    <main style={{ padding: '24px' }}>
      <h1>Not found</h1>
      <p>
        No page at <code>{path}</code>. <Link to="/">Back to Studio</Link>
      </p>
    </main>
  );
}
