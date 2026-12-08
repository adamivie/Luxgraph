/**
 * A loopback HTTP + WebSocket proxy in front of a real engine, for tests that cut the
 * Studio's connection (07 §27.6 exit tests 4 and 5). The Studio's engine socket lives in
 * the net worker, which Playwright's `routeWebSocket` does not see, so the cut happens here:
 *
 * - `drop()` terminates every proxied socket (both ends, no close handshake): the engine sees
 *   the client vanish, the Studio sees the socket fail and starts reconnecting;
 * - `block(true)` refuses new upgrades (the engine looks unreachable) until `block(false)`.
 *
 * Plain HTTP (the Studio app, REST) is forwarded unchanged. `Origin` and `Host` are rewritten
 * to the engine's own, so the engine's origin check sees a same-origin page.
 */

import { createServer, request, type IncomingMessage, type Server } from 'node:http';
import { type AddressInfo, type Socket } from 'node:net';

import WebSocket, { WebSocketServer } from 'ws';

export class WsProxy {
  private readonly sockets = new Set<WebSocket>();
  private blocked = false;
  /** Observes every text frame (`up` = Studio → engine). */
  tap: ((dir: 'up' | 'down', text: string) => void) | null = null;

  private readonly server: Server;
  private readonly wss: WebSocketServer;
  readonly url: string;

  private constructor(server: Server, wss: WebSocketServer, url: string) {
    this.server = server;
    this.wss = wss;
    this.url = url;
  }

  static async start(target: { readonly port: number }): Promise<WsProxy> {
    const upstream = `127.0.0.1:${String(target.port)}`;
    const server = createServer((req, res) => {
      const fwd = request(
        {
          host: '127.0.0.1',
          port: target.port,
          method: req.method,
          path: req.url,
          headers: {
            ...req.headers,
            host: upstream,
            ...(req.headers.origin === undefined ? {} : { origin: `http://${upstream}` }),
          },
        },
        (up) => {
          res.writeHead(up.statusCode ?? 502, up.headers);
          up.pipe(res);
        },
      );
      fwd.on('error', () => {
        res.writeHead(502).end();
      });
      req.pipe(fwd);
    });
    const wss = new WebSocketServer({ noServer: true });
    await new Promise<void>((resolve) => {
      server.listen(0, '127.0.0.1', resolve);
    });
    const proxy = new WsProxy(server, wss, `http://127.0.0.1:${String((server.address() as AddressInfo).port)}/`);
    server.on('upgrade', (req: IncomingMessage, socket: Socket, head: Buffer) => {
      proxy.upgrade(req, socket, head, upstream);
    });
    return proxy;
  }

  private upgrade(req: IncomingMessage, socket: Socket, head: Buffer, upstream: string): void {
    if (this.blocked) {
      socket.destroy();
      return;
    }
    const protocols = (req.headers['sec-websocket-protocol'] ?? '')
      .split(',')
      .map((p) => p.trim())
      .filter((p) => p.length > 0);
    const engine = new WebSocket(`ws://${upstream}${req.url ?? '/ws'}`, protocols, {
      headers: { Origin: `http://${upstream}` },
    });
    const pending: { data: WebSocket.RawData; binary: boolean }[] = [];
    engine.once('open', () => {
      this.wss.handleUpgrade(req, socket, head, (client) => {
        this.sockets.add(client);
        this.sockets.add(engine);
        for (const m of pending.splice(0)) client.send(m.data, { binary: m.binary });
        engine.on('message', (data, binary) => {
          if (!binary) this.tap?.('down', String(data));
          client.send(data, { binary });
        });
        client.on('message', (data, binary) => {
          if (!binary) this.tap?.('up', String(data));
          if (engine.readyState === WebSocket.OPEN) engine.send(data, { binary });
        });
        const close = (): void => {
          this.sockets.delete(client);
          this.sockets.delete(engine);
          client.terminate();
          engine.terminate();
        };
        client.on('close', close);
        engine.on('close', close);
        client.on('error', close);
        engine.on('error', close);
      });
    });
    engine.on('message', (data, binary) => {
      if (!this.sockets.has(engine)) pending.push({ data, binary });
    });
    engine.once('error', () => {
      socket.destroy();
    });
    engine.once('unexpected-response', () => {
      socket.destroy();
    });
  }

  /** Cuts every proxied connection at once (both ends). */
  drop(): void {
    for (const s of [...this.sockets]) s.terminate();
    this.sockets.clear();
  }

  /** Refuses (`true`) or accepts (`false`) new engine connections. */
  block(on: boolean): void {
    this.blocked = on;
  }

  async close(): Promise<void> {
    this.drop();
    this.wss.close();
    this.server.closeAllConnections();
    await new Promise<void>((resolve) => {
      this.server.close(() => {
        resolve();
      });
    });
  }
}
