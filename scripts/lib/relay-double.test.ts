import { afterEach, expect, test } from "bun:test";
import { type RelayDouble, startRelayDouble } from "./relay-double";

let relay: RelayDouble;
afterEach(() => relay?.stop());

interface Client {
  ws: WebSocket;
  messages: (string | ArrayBuffer)[];
  closed: Promise<{ code: number; reason: string }>;
  next(): Promise<string | ArrayBuffer>;
}

function connect(path: string): Promise<Client> {
  const ws = new WebSocket(`${relay.url}${path}`);
  ws.binaryType = "arraybuffer";
  const messages: (string | ArrayBuffer)[] = [];
  const waiters: ((value: string | ArrayBuffer) => void)[] = [];
  ws.onmessage = (event) => {
    const waiter = waiters.shift();
    if (waiter) waiter(event.data);
    else messages.push(event.data);
  };
  const closed = new Promise<{ code: number; reason: string }>((done) => {
    ws.onclose = (event) => done({ code: event.code, reason: event.reason });
  });
  const next = () =>
    new Promise<string | ArrayBuffer>((done) => {
      const queued = messages.shift();
      if (queued !== undefined) done(queued);
      else waiters.push(done);
    });
  return new Promise((done, reject) => {
    ws.onopen = () => done({ ws, messages, closed, next });
    ws.onerror = () => reject(new Error("connect failed"));
  });
}

const parsed = async (client: Client) => JSON.parse((await client.next()) as string);

test("host opens, guest joins, binary frames are forwarded and close burns the room", async () => {
  relay = await startRelayDouble();
  const host = await connect("/v1/rooms/ABCD?role=host");
  expect((await parsed(host)).type).toBe("welcome");
  const guest = await connect("/v1/rooms/ABCD?role=guest");
  expect(await parsed(guest)).toMatchObject({ type: "welcome", role: "guest" });
  expect(await parsed(guest)).toEqual({ type: "peer_joined" });
  expect(await parsed(host)).toEqual({ type: "peer_joined" });

  host.ws.send(new Uint8Array([1, 2, 3]));
  expect([...new Uint8Array((await guest.next()) as ArrayBuffer)]).toEqual([1, 2, 3]);

  guest.ws.send(JSON.stringify({ type: "close" }));
  expect(await parsed(host)).toEqual({ type: "peer_left" });
  expect(await parsed(host)).toEqual({ type: "closed", reason: "burned" });
  expect((await host.closed).code).toBe(1000);
  expect(relay.events.map(([kind]) => kind)).toEqual(["room_opened", "peer_joined", "room_burned"]);
});

test("a second opener gets nameplate_taken and a joiner without a room gets room_not_found", async () => {
  relay = await startRelayDouble();
  const host = await connect("/v1/rooms/WXYZ?role=host");
  await host.next();
  const again = await connect("/v1/rooms/WXYZ?role=host");
  expect(await parsed(again)).toEqual({ type: "error", code: "nameplate_taken" });
  expect(await again.closed).toEqual({ code: 4001, reason: "nameplate_taken" });
  const lost = await connect("/v1/rooms/QQQQ?role=guest");
  expect(await parsed(lost)).toEqual({ type: "error", code: "room_not_found" });
});

test("text frames other than close are protocol errors", async () => {
  relay = await startRelayDouble();
  const host = await connect("/v1/rooms/HJKM?role=host");
  await host.next();
  host.ws.send("hello");
  expect(await parsed(host)).toEqual({ type: "error", code: "protocol" });
  expect((await host.closed).code).toBe(4001);
});

test("HTTP checks run before the upgrade", async () => {
  relay = await startRelayDouble({ rateLimitPerMinute: 1 });
  const http = relay.url.replace("ws://", "http://");
  expect(await (await fetch(`${http}/v1/health`)).json()).toEqual({ ok: true, version: "0.0.0-double" });
  expect((await fetch(`${http}/v1/rooms/ABCD?role=nobody`)).status).toBe(400);
  expect((await fetch(`${http}/v1/rooms/ABCD?role=host`)).status).toBe(426);
  const limited = await fetch(`${http}/v1/rooms/ABCD?role=host`);
  expect(limited.status).toBe(429);
  expect(limited.headers.get("retry-after")).toBe("60");
});

test("rooms expire with close 4000", async () => {
  relay = await startRelayDouble({ ttlSeconds: 0.2 });
  const host = await connect("/v1/rooms/TTTT?role=host");
  await host.next();
  expect(await parsed(host)).toEqual({ type: "closed", reason: "expired" });
  expect((await host.closed).code).toBe(4000);
});
