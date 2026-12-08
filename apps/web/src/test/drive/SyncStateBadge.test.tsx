import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import type { DriveAsset } from "../../api/drive";
import { SyncStateBadge, syncStateOf } from "../../features/drive/explorer/SyncStateBadge";

function asset(overrides: Partial<DriveAsset> = {}): DriveAsset {
  return {
    created_at: "2026-12-01T10:00:00Z",
    favorite: false,
    filename: "factura.pdf",
    folder_id: null,
    id: "asset-1",
    kind: "document",
    mime_type: "application/pdf",
    mode: "drive",
    processing_state: "indexed",
    sha256: "abc",
    size_bytes: 2048,
    updated_at: "2026-12-01T10:00:00Z",
    ...overrides,
  };
}

describe("syncStateOf", () => {
  it("maps the backend remote states and their aliases", () => {
    expect(syncStateOf(asset({ remote_state: "remote" }))).toBe("remote");
    expect(syncStateOf(asset({ remote_state: "uploaded" }))).toBe("remote");
    expect(syncStateOf(asset({ remote_state: "uploading" }))).toBe("uploading");
    expect(syncStateOf(asset({ remote_state: "pending" }))).toBe("uploading");
    expect(syncStateOf(asset({ remote_state: "failed" }))).toBe("failed");
    expect(syncStateOf(asset({ remote_state: "local_only", locally_available: true }))).toBe("local");
  });

  it("is unknown without an asset, without a computed remote state or with an unexpected value", () => {
    expect(syncStateOf(undefined)).toBeNull();
    expect(syncStateOf(asset({ locally_available: true, remote_state: null }))).toBeNull();
    expect(syncStateOf(asset())).toBeNull();
    expect(syncStateOf(asset({ remote_state: "mystery" }))).toBeNull();
  });
});

describe("SyncStateBadge", () => {
  it("renders an icon with an accessible label and a title in the icon variant", () => {
    render(<SyncStateBadge asset={asset({ remote_state: "remote" })} variant="icon" />);

    const badge = screen.getByRole("img", { name: "En Telegram" });
    expect(badge).toHaveAttribute("title", "En Telegram");
    expect(badge).toHaveAttribute("data-sync-state", "remote");
  });

  it("renders the icon and the text in the label variant", () => {
    const { rerender } = render(<SyncStateBadge asset={asset({ remote_state: "failed" })} variant="label" />);
    expect(screen.getByText("No se pudo subir")).toBeInTheDocument();

    rerender(<SyncStateBadge asset={asset({ remote_state: "uploading" })} variant="label" />);
    expect(screen.getByText("Subiendo…")).toBeInTheDocument();

    rerender(<SyncStateBadge asset={asset({ remote_state: "local_only" })} variant="label" />);
    expect(screen.getByText("Solo en este dispositivo")).toBeInTheDocument();
  });

  it("renders nothing when the state is unknown", () => {
    const { container } = render(<SyncStateBadge asset={asset()} variant="icon" />);
    expect(container).toBeEmptyDOMElement();
  });
});
