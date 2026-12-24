/** The built web UI on its own loopback port, with `/api` passed on to one device's engine: what a person opens. */

import { existsSync, statSync } from "node:fs";
import { join, normalize } from "node:path";

/** Set by the connection, not by the page, or no longer true once `fetch` has decoded the body. */
const droppedRequest = ["host", "origin", "connection", "accept-encoding"];
const droppedResponse = ["content-encoding", "content-length", "transfer-encoding", "connection"];

export interface WebServer {
  url: string;
  stop(): Promise<void>;
}

export function serveWeb(dist: string, apiPort: number): WebServer {
  const index = join(dist, "index.html");
  if (!existsSync(index)) throw new Error(`${index} is missing: run \`npm --prefix apps/web run build\` first`);
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request, self) {
      const url = new URL(request.url);
      if (url.pathname === "/api" || url.pathname.startsWith("/api/")) {
        // `/api/events` stays open for as long as the page does.
        self.timeout(request, 0);
        return proxy(request, `http://127.0.0.1:${apiPort}${url.pathname}${url.search}`);
      }
      const file = join(dist, normalize(decodeURIComponent(url.pathname)));
      if (file.startsWith(dist) && existsSync(file) && statSync(file).isFile()) return new Response(Bun.file(file));
      return new Response(Bun.file(index));
    },
  });
  return { stop: () => server.stop(true), url: `http://127.0.0.1:${server.port}` };
}

async function proxy(request: Request, target: string): Promise<Response> {
  const headers = new Headers(request.headers);
  for (const name of droppedRequest) headers.delete(name);
  const hasBody = request.method !== "GET" && request.method !== "HEAD";
  try {
    const answer = await fetch(target, {
      body: hasBody ? await request.arrayBuffer() : undefined,
      headers,
      method: request.method,
      redirect: "manual",
      signal: request.signal,
    });
    const answered = new Headers(answer.headers);
    for (const name of droppedResponse) answered.delete(name);
    return new Response(answer.body, { headers: answered, status: answer.status });
  } catch {
    return new Response("the engine of this device is not running", { status: 502 });
  }
}
