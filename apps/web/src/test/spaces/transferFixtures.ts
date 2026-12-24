import { vi } from "vitest";
import type { SpacesApi, SpaceTransfer } from "../../api/spaces";

/** 24 items on their way from Mi espacio to Familia. */
export function makeTransfer(overrides: Partial<SpaceTransfer> = {}): SpaceTransfer {
  return {
    cancelled: 0,
    copied: 0,
    created_at: "2026-12-24T09:00:00Z",
    done: 0,
    failed: 0,
    failures: [],
    finished_at: null,
    id: "xfer_1",
    mode: "copy",
    source_space_id: "personal",
    state: "running",
    target_album_id: null,
    target_space_id: "spc_fam",
    total: 24,
    undoable: true,
    undone_at: null,
    ...overrides,
  };
}

export function transfersApi() {
  return {
    cancelTransfer: vi.fn<SpacesApi["cancelTransfer"]>(),
    getTransfer: vi.fn<SpacesApi["getTransfer"]>(),
    listTransfers: vi.fn<SpacesApi["listTransfers"]>(async () => ({ items: [] })),
    startTransfer: vi.fn<SpacesApi["startTransfer"]>(async () => ({ accepted: 1, transfer_id: "xfer_1" })),
    undoTransfer: vi.fn<SpacesApi["undoTransfer"]>(),
  };
}
