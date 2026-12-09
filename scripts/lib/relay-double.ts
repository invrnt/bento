/**
 * Local pairing relay implementing docs/api/pairing-relay-contract.md, for smoke runs and the Android journeys.
 *
 * Behavior mirrors `apps/relay`: the opener first (`mode=open`, default for the host), `nameplate_taken` while a room
 * lives or is burned, `room_not_found` / `room_full` for joiners (`mode=join`, default for the guest; a joiner with the
 * opener's role gets `room_not_found`), burning on close command or disconnect, error frames followed by close `4001`,
 * expiry with close `4000`, 64 KiB / 128 frame limits, and `429` before upgrade.
 *
 *     bun scripts/lib/relay-double.ts [--host 127.0.0.1] [--port 0]   # prints BENTO_RELAY_READY {"url":...,"port":N}
 */

import type { ServerWebSocket } from "bun";

const NAMEPLATE = /^\/v1\/rooms\/([0-9A-HJKMNP-TV-Z]{4})$/;
const ROLES = ["host", "guest"] as const;
const MODES = ["open", "join"] as const;
type Role = (typeof ROLES)[number];
type Mode = (typeof MODES)[number];

interface SocketData {
  nameplate: string;
  role: Role;
  mode: Mode;
  room?: Room;
}
type Socket = ServerWebSocket<SocketData>;

interface Room {
  createdAt: number;
  expiresAt: number;
  sockets: Partial<Record<Role, Socket>>;
  burned: boolean;
  opener: Role;
  guestJoined: boolean;
  frames: Record<Role, number>;
  frameSizes: number[];
  alarm?: ReturnType<typeof setTimeout>;
}

export interface RelayDoubleOptions {
  host?: string;
  port?: number;
  ttlSeconds?: number;
  maxFrameBytes?: number;
  maxFramesPerSide?: number;
  rateLimitPerMinute?: number | null;
  /** False behaves like a relay older than `mode`: the parameter is ignored. */
  supportsMode?: boolean;
}

export interface RelayDouble {
  url: string;
  port: number;
  /** What happened, for tests: `[kind, detail]`. */
  events: [string, string][];
  stop(): Promise<void>;
}

const now = () => performance.now() / 1000;

function json(status: number, payload: object, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(payload), { status, headers: { "Content-Type": "application/json", ...headers } });
}

function send(ws: Socket, payload: object): void {
  try {
    ws.send(JSON.stringify(payload));
  } catch {
    // already closed
  }
}

function close(ws: Socket, code: number, reason: string): void {
  try {
    ws.close(code, reason);
  } catch {
    // already closed
  }
}

export async function startRelayDouble(options: RelayDoubleOptions = {}): Promise<RelayDouble> {
  const ttl = options.ttlSeconds ?? 600;
  const maxFrameBytes = options.maxFrameBytes ?? 64 * 1024;
  const maxFramesPerSide = options.maxFramesPerSide ?? 128;
  const rateLimit = options.rateLimitPerMinute ?? null;
  const supportsMode = options.supportsMode ?? true;
  const rooms = new Map<string, Room>();
  const events: [string, string][] = [];
  let connections: number[] = [];

  const welcome = (role: Role, room: Room) => ({
    type: "welcome",
    role,
    expires_at: new Date(Date.now() + (room.expiresAt - now()) * 1000).toISOString(),
  });

  function expire(nameplate: string): void {
    const room = rooms.get(nameplate);
    if (!room) return;
    rooms.delete(nameplate);
    clearTimeout(room.alarm);
    events.push(["room_expired", nameplate]);
    for (const ws of Object.values(room.sockets)) {
      if (!ws) continue;
      send(ws, { type: "closed", reason: "expired" });
      close(ws, 4000, "expired");
    }
  }

  function burn(room: Room, initiator: Role | null): void {
    if (room.burned) return;
    room.burned = true;
    events.push(["room_burned", initiator ?? "disconnect"]);
    for (const [role, ws] of Object.entries(room.sockets) as [Role, Socket][]) {
      if (role !== initiator) send(ws, { type: "peer_left" });
      send(ws, { type: "closed", reason: "burned" });
      close(ws, 1000, "burned");
    }
  }

  function fail(room: Room, ws: Socket, role: Role, code: string): void {
    events.push(["frame_rejected", code]);
    send(ws, { type: "error", code });
    close(ws, 4001, code);
    burn(room, role);
  }

  function admitOpener(nameplate: string, ws: Socket, role: Role): string | null {
    const existing = rooms.get(nameplate);
    if (existing) {
      if (now() < existing.expiresAt) return "nameplate_taken";
      expire(nameplate);
    }
    const created = now();
    const room: Room = {
      createdAt: created,
      expiresAt: created + ttl,
      sockets: { [role]: ws },
      burned: false,
      opener: role,
      guestJoined: false,
      frames: { host: 0, guest: 0 },
      frameSizes: [],
    };
    room.alarm = setTimeout(() => expire(nameplate), ttl * 1000);
    rooms.set(nameplate, room);
    events.push(["room_opened", nameplate]);
    send(ws, welcome(role, room));
    return null;
  }

  function admitJoiner(nameplate: string, ws: Socket, role: Role): string | null {
    const room = rooms.get(nameplate);
    if (!room || room.opener === role) return "room_not_found";
    if (now() >= room.expiresAt) {
      expire(nameplate);
      return "expired";
    }
    if (room.burned) return room.guestJoined ? "room_full" : "room_not_found";
    if (room.guestJoined) return "room_full";
    const opener = room.sockets[room.opener];
    if (!opener) {
      burn(room, null);
      return "room_not_found";
    }
    room.guestJoined = true;
    room.sockets[role] = ws;
    send(ws, welcome(role, room));
    send(ws, { type: "peer_joined" });
    send(opener, { type: "peer_joined" });
    events.push(["peer_joined", nameplate]);
    return null;
  }

  const server = Bun.serve<SocketData>({
    hostname: options.host ?? "127.0.0.1",
    port: options.port ?? 0,
    fetch(request, srv) {
      const url = new URL(request.url);
      if (url.pathname === "/v1/health") return json(200, { ok: true, version: "0.0.0-double" });
      const match = NAMEPLATE.exec(url.pathname);
      if (!match) return json(404, { type: "error", code: "not_found" });
      const roles = url.searchParams.getAll("role");
      if (roles.length !== 1 || !ROLES.includes(roles[0] as Role)) {
        return json(400, { type: "error", code: "invalid_role" });
      }
      const modes = url.searchParams.getAll("mode");
      if (supportsMode && (modes.length > 1 || (modes.length && !MODES.includes(modes[0] as Mode)))) {
        return json(400, { type: "error", code: "invalid_mode" });
      }
      if (rateLimit !== null) {
        const stamp = now();
        connections = connections.filter((seen) => stamp - seen < 60);
        if (connections.length >= rateLimit) {
          return json(429, { type: "error", code: "rate_limited" }, { "Retry-After": "60" });
        }
        connections.push(stamp);
      }
      if (!(request.headers.get("connection") ?? "").toLowerCase().includes("upgrade")) {
        return json(426, { type: "error", code: "upgrade_required" });
      }
      const role = roles[0] as Role;
      const fallback: Mode = role === "host" ? "open" : "join";
      const mode = supportsMode ? ((modes[0] as Mode | undefined) ?? fallback) : fallback;
      if (srv.upgrade(request, { data: { nameplate: match[1] as string, role, mode } })) return undefined;
      return json(426, { type: "error", code: "upgrade_required" });
    },
    websocket: {
      perMessageDeflate: false,
      maxPayloadLength: 16 * 1024 * 1024,
      open(ws) {
        const { nameplate, role, mode } = ws.data;
        const error = mode === "open" ? admitOpener(nameplate, ws, role) : admitJoiner(nameplate, ws, role);
        if (error) {
          events.push(["rejected", error]);
          send(ws, { type: "error", code: error });
          close(ws, 4001, error);
          return;
        }
        ws.data.room = rooms.get(nameplate);
      },
      message(ws, message) {
        const { nameplate, role, room } = ws.data;
        if (!room || room.burned) return;
        if (now() >= room.expiresAt) {
          expire(nameplate);
          return;
        }
        const size = typeof message === "string" ? Buffer.byteLength(message) : message.byteLength;
        if (size > maxFrameBytes) {
          fail(room, ws, role, "message_too_large");
          return;
        }
        if (typeof message === "string") {
          let command: unknown = null;
          try {
            command = JSON.parse(message);
          } catch {
            command = null;
          }
          const isClose =
            command !== null &&
            typeof command === "object" &&
            !Array.isArray(command) &&
            Object.keys(command).length === 1 &&
            (command as { type?: unknown }).type === "close";
          if (isClose) burn(room, role);
          else fail(room, ws, role, "protocol");
          return;
        }
        const peer = room.sockets[role === "host" ? "guest" : "host"];
        if (!peer || room.frames[role] >= maxFramesPerSide) {
          fail(room, ws, role, "protocol");
          return;
        }
        room.frames[role] += 1;
        room.frameSizes.push(size);
        if (peer.send(message) === 0) burn(room, null);
      },
      close(ws) {
        const { nameplate, role, room } = ws.data;
        if (room && rooms.get(nameplate) === room && !room.burned && room.sockets[role] === ws) burn(room, null);
      },
    },
  });

  const port = server.port as number;
  return {
    url: `ws://${options.host ?? "127.0.0.1"}:${port}`,
    port,
    events,
    async stop() {
      for (const room of rooms.values()) clearTimeout(room.alarm);
      server.stop(true);
    },
  };
}

if (import.meta.main) {
  const args = process.argv.slice(2);
  const value = (flag: string) => {
    const index = args.indexOf(flag);
    return index >= 0 ? args[index + 1] : undefined;
  };
  const relay = await startRelayDouble({ host: value("--host"), port: Number(value("--port") ?? 0) });
  console.log(`BENTO_RELAY_READY ${JSON.stringify({ url: relay.url, port: relay.port })}`);
  const stop = () => relay.stop().then(() => process.exit(0));
  process.on("SIGTERM", stop);
  process.on("SIGINT", stop);
}
