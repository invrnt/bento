import { vi } from "vitest";
import type { PeopleApi, PeopleStatus, Person, PersonKind, PhotoFace, Suggestion } from "../../api/people";

export const ready: PeopleStatus = {
  analyzed: 40,
  analyzer_available: true,
  enabled: true,
  faces: 61,
  pets: 0,
  pets_analyzed: 0,
  pets_available: false,
  photos: 40,
};

export function person(id: string, name: string | null, photos = 5, extra: Partial<Person> = {}): Person {
  return {
    cover: { asset_id: `asset_${id}`, box: [0.4, 0.2, 0.2, 0.3], idx: 0 },
    face_count: photos,
    hidden: false,
    id,
    kind: "person",
    name,
    named: name !== null,
    photo_count: photos,
    ...extra,
  };
}

export function pet(id: string, name: string | null, photos = 5, extra: Partial<Person> = {}): Person {
  return person(id, name, photos, { kind: "cat", ...extra });
}

export function photoFace(idx: number, personId: string | null, name: string | null, kind: PersonKind = "person") {
  return { box: [0, 0, 0.1, 0.1], idx, kind, name, person_id: personId, small: personId === null } satisfies PhotoFace;
}

/** A question about the group `id`, whose faces are `<id>_0:1000`, `<id>_1:1000`… */
export function suggestion(id: string, candidates: Person[], photos = 5): Suggestion {
  const assets = Array.from({ length: photos }, (_, index) => `${id}_${index}`);
  return {
    candidates,
    faces: assets.map((asset) => `${asset}:1000`),
    id,
    kind: "cat",
    photo_count: photos,
    samples: assets.slice(0, 4).map((asset_id) => ({ asset_id, box: [0.1, 0.1, 0.5, 0.5], idx: 1000 })),
  };
}

export function makeApi(overrides: Partial<PeopleApi> = {}): PeopleApi {
  return {
    answerSuggestion: vi.fn().mockResolvedValue(undefined),
    deleteAll: vi.fn().mockResolvedValue(40),
    getPerson: vi.fn(),
    listPeople: vi.fn().mockResolvedValue({ items: [], status: ready }),
    merge: vi.fn(),
    photoFaces: vi.fn().mockResolvedValue([]),
    removeFaces: vi.fn(),
    restoreFaces: vi.fn(),
    setEnabled: vi.fn(async (enabled: boolean) => ({ ...ready, enabled })),
    status: vi.fn().mockResolvedValue(ready),
    suggestions: vi.fn().mockResolvedValue([]),
    undoSuggestion: vi.fn().mockResolvedValue(undefined),
    unmerge: vi.fn(),
    update: vi.fn(),
    ...overrides,
  };
}

/** The list answer for `items`. */
export function listing(items: Person[], status: Partial<PeopleStatus> = {}) {
  return vi.fn().mockResolvedValue({ items, status: { ...ready, ...status } });
}
