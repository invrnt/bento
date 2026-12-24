import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SpaceEvent } from "../../api/spaces";
import { newsDay, newsWhat } from "../../features/spaces/news/newsModel";
import { SpaceNewsStrip } from "../../features/spaces/news/SpaceNewsStrip";
import type { NewsApi } from "../../features/spaces/news/useSpaceNews";
import type { ChangeStream } from "../../lib/changeStream";
import { makeSpace } from "./fixtures";

afterEach(() => {
  cleanup();
  window.history.pushState({}, "", "/");
});

const makeEvent = (overrides: Partial<SpaceEvent> = {}): SpaceEvent => ({
  count: 24,
  day: "2026-12-20",
  id: "added:777:2026-12-20",
  kind: "added",
  last_at: "2026-12-20T10:00:00Z",
  media_count: 24,
  notify: true,
  sample_asset_ids: ["asset_1", "asset_2"],
  samples: [
    { asset_id: "asset_1", folder_id: null, kind: "image", name: "playa.jpg" },
    { asset_id: "asset_2", folder_id: null, kind: "image", name: "mar.jpg" },
  ],
  seen: false,
  user: { name: "Carlos", user_id: 777 },
  ...overrides,
});

function setUp(events: SpaceEvent[]) {
  const api = {
    ackEvents: vi.fn<NewsApi["ackEvents"]>(async () => ({ items: events.map((event) => ({ ...event, seen: true })) })),
    listEvents: vi.fn<NewsApi["listEvents"]>(async () => ({ items: events })),
  };
  let change: () => void = () => undefined;
  const stream: ChangeStream = {
    isOpen: () => true,
    subscribe: (_topics, onChange) => {
      change = onChange;
      return () => undefined;
    },
  };
  const onOpenAsset = vi.fn();
  render(
    <main id="main-content" tabIndex={-1}>
      <SpaceNewsStrip api={api} onOpenAsset={onOpenAsset} space={makeSpace()} stream={stream} />
    </main>,
  );
  return { api, change: () => act(async () => change()), onOpenAsset };
}

describe("news texts", () => {
  it("says photos, files or items by what they are", () => {
    expect(newsWhat({ count: 24, media_count: 24 })).toBe("24 fotos");
    expect(newsWhat({ count: 1, media_count: 1 })).toBe("1 foto");
    expect(newsWhat({ count: 24, media_count: 0 })).toBe("24 archivos");
    expect(newsWhat({ count: 24, media_count: 20 })).toBe("24 elementos");
  });

  it("names today and yesterday", () => {
    const now = new Date(2026, 11, 24, 9);
    expect(newsDay("2026-12-24", now)).toBe("hoy");
    expect(newsDay("2026-12-23", now)).toBe("ayer");
    expect(newsDay("2026-12-20", now)).toBe("20 de diciembre");
  });
});

describe("SpaceNewsStrip", () => {
  it("shows nothing for what was seen or was only deleted", async () => {
    const { api } = setUp([makeEvent({ seen: true }), makeEvent({ id: "trashed:777:2026-12-20", kind: "trashed" })]);
    await waitFor(() => expect(api.listEvents).toHaveBeenCalledWith("spc_fam"));
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();
  });

  it("opens the items and marks as seen exactly what was shown", async () => {
    const { api, onOpenAsset } = setUp([makeEvent()]);
    fireEvent.click(await screen.findByRole("button", { name: "Ver: Carlos añadió 24 fotos" }));
    expect(api.ackEvents).toHaveBeenCalledWith("spc_fam", {
      items: [{ count: 24, id: "added:777:2026-12-20", last_at: "2026-12-20T10:00:00Z" }],
      mark: "seen",
    });
    const first = await screen.findByRole("button", { name: "Abrir playa.jpg (1 de 2)" });
    expect(first).toHaveFocus();
    fireEvent.click(screen.getByRole("button", { name: "Abrir mar.jpg (2 de 2)" }));
    expect(onOpenAsset).toHaveBeenCalledWith("asset_2");
    fireEvent.click(screen.getByRole("button", { name: "Ocultar novedad" }));
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();
    expect(api.ackEvents).toHaveBeenCalledTimes(1);
  });

  it("stays away once dismissed, and comes back when there is more", async () => {
    const { api, change } = setUp([makeEvent()]);
    api.ackEvents.mockRejectedValue(new Error("offline"));
    fireEvent.click(await screen.findByRole("button", { name: "Ocultar novedad" }));
    await change();
    expect(screen.queryByRole("complementary")).not.toBeInTheDocument();
    api.listEvents.mockResolvedValue({ items: [makeEvent({ count: 30, last_at: "2026-12-20T12:00:00Z" })] });
    await change();
    expect(await screen.findByText("Carlos añadió 30 elementos")).toBeInTheDocument();
  });

  it("leaves the focus in the page when the last one is dismissed", async () => {
    setUp([makeEvent()]);
    const dismiss = await screen.findByRole("button", { name: "Ocultar novedad" });
    dismiss.focus();
    fireEvent.click(dismiss);
    await waitFor(() => expect(screen.getByRole("main")).toHaveFocus());
  });

  it("shows the name of what is not a photo and opens it in its folder", async () => {
    const samples: SpaceEvent["samples"] = [
      { asset_id: "asset_1", folder_id: null, kind: "video", name: "ola.mp4" },
      { asset_id: "asset_2", folder_id: "fld_1", kind: "pdf", name: "Billetes.pdf" },
    ];
    const { onOpenAsset } = setUp([makeEvent({ count: 2, media_count: 1, samples })]);
    fireEvent.click(await screen.findByRole("button", { name: "Ver: Carlos añadió 2 elementos" }));
    fireEvent.click(screen.getByRole("button", { name: "Abrir ola.mp4 (1 de 2)" }));
    expect(onOpenAsset).toHaveBeenCalledWith("asset_1");
    expect(screen.queryByText("ola.mp4")).not.toBeInTheDocument();
    expect(screen.getByText("Billetes.pdf")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Abrir Billetes.pdf (2 de 2)" }));
    expect(window.location.pathname).toBe("/spaces/spc_fam/drive/folders/fld_1");
    expect(window.history.state).toEqual({ bentoDriveReveal: "asset:asset_2" });
    expect(onOpenAsset).toHaveBeenCalledTimes(1);
  });

  it("opens a single file without a list", async () => {
    const samples: SpaceEvent["samples"] = [
      { asset_id: "asset_2", folder_id: null, kind: "document", name: "Lista.docx" },
    ];
    const { onOpenAsset } = setUp([makeEvent({ count: 1, media_count: 0, samples })]);
    fireEvent.click(await screen.findByRole("button", { name: "Ver: Carlos añadió 1 archivo" }));
    expect(window.location.pathname).toBe("/spaces/spc_fam/drive");
    expect(onOpenAsset).not.toHaveBeenCalled();
  });
});
