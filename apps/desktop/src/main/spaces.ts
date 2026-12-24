import type { UploadApiClient } from "./send-to";

const SPACE_ID = /^spc_[A-Za-z0-9_-]{22}$/u;
const MAX_SPACES = 50;
const MAX_NAME_LENGTH = 80;

/** A shared space as the host needs it. Its name and its owner's come from other people: never log them. */
export interface SharedSpace {
  id: string;
  name: string | null;
  ownerName: string | null;
  state: string;
  /** Mounted here and not on its way out, so files may be sent to it. */
  open: boolean;
}

/** Where files go; `space: null` is the personal space. */
export interface SpaceDestination {
  space: SharedSpace | null;
}

/** Why a shared space took no files. */
export type SpaceProblem = "space_ended" | "space_not_ready";

export function isSharedSpaceId(value: unknown): value is string {
  return typeof value === "string" && SPACE_ID.test(value);
}

/** One clean line of someone else's text for a native dialog or notification; `null` when nothing is left. */
export function displayName(value: unknown): string | null {
  if (typeof value !== "string") return null;
  // Control, separator, zero-width and bidirectional characters. The joiner of emoji sequences stays.
  const clean = value
    .replace(
      /[\p{Cc}\p{Zl}\p{Zp}\s\u{61c}\u{200b}\u{200e}\u{200f}\u{202a}-\u{202e}\u{2060}\u{2066}-\u{2069}\u{feff}]+/gu,
      " ",
    )
    .trim();
  const characters = [...clean];
  if (!characters.length) return null;
  return characters.length > MAX_NAME_LENGTH ? `${characters.slice(0, MAX_NAME_LENGTH - 1).join("")}…` : clean;
}

/** Defensive parse of `GET /api/spaces`, without the personal space; `null` when it is not a usable answer. */
export function parseSharedSpaces(value: unknown): SharedSpace[] | null {
  const items = (value as { items?: unknown } | null)?.items;
  if (!Array.isArray(items)) return null;
  const spaces: SharedSpace[] = [];
  for (const candidate of items.slice(0, MAX_SPACES)) {
    if (!candidate || typeof candidate !== "object") continue;
    const item = candidate as Record<string, unknown>;
    if (item.kind !== "shared" || !isSharedSpaceId(item.id)) continue;
    const state = typeof item.state === "string" ? item.state : "";
    spaces.push({
      id: item.id,
      name: displayName(item.name),
      ownerName: displayName((item.owner as { name?: unknown } | null | undefined)?.name),
      state,
      open: (state === "active" || state === "bootstrapping") && item.leaving !== true && item.deleting !== true,
    });
  }
  return spaces;
}

/** The code of an engine error answer (`{error: {code}}`), or "". */
export function apiErrorCode(body: unknown): string {
  const error = (body as { error?: unknown } | null)?.error ?? body;
  const code = (error as { code?: unknown } | null)?.code;
  return typeof code === "string" ? code : "";
}

export function spaceProblem(code: string): SpaceProblem | null {
  if (code === "space_not_found") return "space_ended";
  if (code === "space_not_ready") return "space_not_ready";
  return null;
}

/** Reads the shared spaces through the authenticated loopback client. */
export class SpacesClient {
  constructor(private readonly client: UploadApiClient) {}

  /** The shared spaces, ended ones included; empty while the feature is off, `null` when they cannot be read. */
  async list(signal?: AbortSignal): Promise<SharedSpace[] | null> {
    try {
      const response = await this.client.apiFetch("/api/spaces", { signal });
      if (response.ok) return parseSharedSpaces(await response.json());
      await response.body?.cancel().catch(() => undefined);
      return response.status === 404 ? [] : null;
    } catch {
      return null;
    }
  }

  /**
   * Whether shared spaces are on. `GET /api/spaces` always answers, so this asks for the joins, which are
   * `404 spaces_disabled` while the feature is off. Rejects when the engine cannot be reached.
   */
  async enabled(signal?: AbortSignal): Promise<boolean> {
    const response = await this.client.apiFetch("/api/spaces/joins", { signal });
    await response.body?.cancel().catch(() => undefined);
    return response.status !== 404;
  }

  async name(spaceId: string): Promise<string | null> {
    return (await this.list())?.find((space) => space.id === spaceId)?.name ?? null;
  }
}
