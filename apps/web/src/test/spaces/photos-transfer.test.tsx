import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { apiClient } from "../../api/client";
import { clearToasts } from "../../components/Toast";
import { PhotosPage } from "../../features/photos/PhotosPage";
import { SpaceProvider } from "../../features/spaces/SpaceContext";
import type { FakeRequest } from "../core/testkit";
import { fakeApi, installMemoryStorage } from "../core/testkit";
import { makePhotoAsset } from "../photos/fixtures";
import { makeSpacesData } from "./fixtures";
import { makeTransfer } from "./transferFixtures";

beforeEach(() => {
  installMemoryStorage();
});

afterEach(() => {
  cleanup();
  act(() => clearToasts());
  vi.restoreAllMocks();
});

describe("Fotos with shared spaces", () => {
  it("sends everything selected in the timeline by the engine's selection", async () => {
    const api = fakeApi({
      "GET /photos/albums": { items: [] },
      "GET /photos/memories": { items: [] },
      "GET /photos/timeline": {
        groups: [{ assets: [makePhotoAsset({ filename: "cena.jpg", id: "asset_1" })], date: "2026-06-20" }],
        next_cursor: null,
      },
      "GET /photos/timeline/index": { months: [{ count: 1, first_cursor: null, month: "2026-06" }] },
      "GET /spaces/transfers": { items: [makeTransfer({ copied: 1, total: 8412 })] },
      "POST /photos/selection": ({ body }: FakeRequest) => {
        expect(body).toMatchObject({ filter: "all", space_id: "personal" });
        return { count: 8412, selection_id: "sel_all" };
      },
      "POST /spaces/transfer": { accepted: 8412, transfer_id: "xfer_1" },
    });
    vi.spyOn(apiClient, "request").mockImplementation((path, options) => api.client.request(path, options));
    render(
      <SpaceProvider data={makeSpacesData()} spaceId="personal">
        <PhotosPage />
      </SpaceProvider>,
    );

    const photo = await screen.findByRole("gridcell", { name: "cena.jpg" });
    fireEvent.keyDown(photo, { ctrlKey: true, key: "a" });
    const bar = await screen.findByRole("toolbar");
    fireEvent.click(await within(bar).findByRole("button", { name: "Copiar o mover a otro espacio" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Copiar a Familia" }));
    const dialog = screen.getByRole("dialog", { name: "Copiar 8.412 elementos a Familia" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Copiar" }));

    await waitFor(() => expect(api.callsTo("POST /spaces/transfer")).toHaveLength(1));
    expect(api.callsTo("POST /spaces/transfer")[0].body).toEqual({
      mode: "copy",
      selection_id: "sel_all",
      target_space_id: "spc_fam",
    });
    // The bar goes with the selection, and the focus moves on to the progress.
    await waitFor(() => expect(screen.queryByRole("toolbar")).not.toBeInTheDocument());
    expect(screen.getByRole("complementary", { name: "Copias y movimientos entre espacios" })).toHaveFocus();
  });
});
