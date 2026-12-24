import type { Space, SpaceJoin } from "../../api/spaces";
import type { SpacesData } from "../../features/spaces/spaceModel";

export function makeSpace(overrides: Partial<Space> = {}): Space {
  return {
    bootstrap: null,
    color: "shu",
    created_at: "2026-12-01T10:00:00Z",
    deleting: false,
    ended_at: null,
    error: null,
    id: "spc_fam",
    joined_at: "2026-12-01T10:00:00Z",
    kind: "shared",
    leaving: false,
    members_count: 4,
    name: "Familia",
    notify: true,
    owner: { name: "Ana", user_id: 7 },
    pending_removals: [],
    pending_requests: 0,
    repairing: false,
    role: "member",
    state: "active",
    usage: { bytes: 0, files: 0 },
    ...overrides,
  };
}

export const personalSpace = makeSpace({
  color: null,
  id: "personal",
  kind: "personal",
  members_count: 1,
  name: null,
  owner: null,
  role: "owner",
});

export function makeJoin(overrides: Partial<SpaceJoin> = {}): SpaceJoin {
  return {
    created_at: "2026-12-20T10:00:00Z",
    error: null,
    expires_at: "2026-12-27T10:00:00Z",
    id: "join_1",
    owner: { name: "Luis" },
    readmission: false,
    safety_emojis: [],
    space: { color: "green", name: "Club de lectura" },
    space_id: "spc_club",
    state: "waiting_approval",
    ...overrides,
  };
}

export function makeSpacesData(overrides: Partial<SpacesData> = {}): SpacesData {
  return {
    canCreate: true,
    enabled: true,
    joins: [],
    limit: 4,
    spaces: [personalSpace, makeSpace()],
    ...overrides,
  };
}
