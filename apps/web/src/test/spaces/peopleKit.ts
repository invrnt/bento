import { vi } from "vitest";
import { apiClient } from "../../api/client";
import type { SpaceInvite, SpaceInviteOutcome, SpaceInviteRequest, SpaceMember } from "../../api/spaces";
import { fakeApi, qrMatrix } from "../core/testkit";
import { makeSpace, personalSpace } from "./fixtures";

export const tenEmojis = ["🐙", "🐶", "🌵", "🔑", "🎈", "🍕", "🚀", "🎸", "⚓", "🐝"];
export const otherEmojis = [...tenEmojis].reverse();
/** An invitation's link with a value no test may find in a log, the storage or the address. */
export const secretLink = "https://bento.example/invite#v=1&d=secreto";

export function makeMember(overrides: Partial<SpaceMember> = {}): SpaceMember {
  return {
    added_at: "2026-12-02T10:00:00Z",
    key_changed: false,
    left_at: null,
    me: false,
    name: "Carlos",
    removed_at: null,
    role: "member",
    safety_emojis: tenEmojis,
    user_id: 9,
    username: "carlos",
    verified: false,
    ...overrides,
  };
}

export const ana = makeMember({
  me: true,
  name: "Ana",
  role: "owner",
  safety_emojis: null,
  user_id: 7,
  username: "ana",
});

export function makeRequest(overrides: Partial<SpaceInviteRequest> = {}): SpaceInviteRequest {
  return {
    is_contact: true,
    name: "Luis",
    requested_at: "2026-12-20T10:00:00Z",
    state: "pending",
    user_id: 12,
    username: "luis",
    ...overrides,
  };
}

export function makeInvite(overrides: Partial<SpaceInvite> = {}): SpaceInvite {
  return {
    approved: null,
    created_at: "2026-12-20T10:00:00Z",
    expires_at: "2026-12-27T10:00:00Z",
    id: "inv_1",
    introduced: [],
    link: "bento://invite?v=1&d=secreto",
    outcome: null,
    qr: { ...qrMatrix, logo_modules: 0 },
    readmissions: [],
    requests: [],
    space_id: "spc_fam",
    state: "open",
    web_link: secretLink,
    ...overrides,
  };
}

/** `invite` once it is over. */
export function ended(
  invite: SpaceInvite,
  outcome: Pick<SpaceInviteOutcome, "result"> & Partial<SpaceInviteOutcome>,
): SpaceInvite {
  const { result } = outcome;
  return {
    ...invite,
    link: null,
    outcome: {
      finished_at: "2026-12-22T10:00:00Z",
      readmission: false,
      user_id: invite.approved?.user_id ?? null,
      ...outcome,
    },
    qr: null,
    state: result === "granted" ? "completed" : result === "expired" ? "expired" : "revoked",
    web_link: null,
  };
}

export const owned = makeSpace({ members_count: 2, role: "owner" });

/** Every API client of the app answers from these routes. */
export function routeSpaces(routes: Record<string, unknown> = {}, spaces = [personalSpace, owned]) {
  const api = fakeApi({
    "GET /spaces": { can_create: true, enabled: true, items: spaces, limit: 4 },
    "GET /spaces/joins": { items: [] },
    "GET /spaces/spc_fam/invites": { items: [] },
    "GET /spaces/spc_fam/members": { items: [ana, makeMember()] },
    ...routes,
  });
  vi.spyOn(apiClient, "request").mockImplementation((path, options) => api.client.request(path, options));
  return api;
}
