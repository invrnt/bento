import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { ApiError } from "../../api/client";
import type { PublicLink } from "../../api/publicLinks";
import { clearToasts, ToastViewport } from "../../components/Toast";
import type { PublicLinkApi, PublicLinkTarget } from "../../features/share/PublicLinkDialog";
import { PublicLinkDialog } from "../../features/share/PublicLinkDialog";
import { formatLinkExpiry } from "../../features/share/publicLinkFormat";

const link: PublicLink = {
  album_id: null,
  asset_id: "asset_1",
  asset_ids: [],
  created_at: "2027-01-01T10:00:00Z",
  expires_at: "2027-01-08T10:00:00Z",
  filename: "playa.jpg",
  id: "AbCdEfGhIjKlMnOp",
  kind: "photo",
  quality: "standard",
  size_bytes: 412_000,
  url: "https://bento.example/s/AbCdEfGhIjKlMnOp#key",
};

const photo: PublicLinkTarget = { id: "asset_1", mimeType: "image/jpeg", name: "playa.jpg" };

function renderDialog(api: PublicLinkApi, target: PublicLinkTarget = photo, onClose = vi.fn()) {
  render(
    <>
      <PublicLinkDialog api={api} onClose={onClose} target={target} />
      <ToastViewport />
    </>,
  );
  return onClose;
}

describe("PublicLinkDialog", () => {
  afterEach(() => act(() => clearToasts()));

  it("creates a 7-day standard link by default, copies it and shows it", async () => {
    const create = vi.fn(async () => link);
    const copy = vi.fn(async () => true);
    renderDialog({ copy, create, list: async () => ({ available: true, items: [] }) });

    fireEvent.click(await screen.findByRole("button", { name: "Crear enlace" }));

    await waitFor(() =>
      expect(create).toHaveBeenCalledWith("asset_1", { lang: "es", quality: "standard", ttlDays: 7 }),
    );
    expect(copy).toHaveBeenCalledWith(link.url);
    expect(await screen.findByRole("textbox", { name: "Enlace" })).toHaveValue(link.url);
    expect(screen.getByText("Enlace creado y copiado")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Borrar enlace" })).toBeInTheDocument();
  });

  it("sends the chosen size and expiry", async () => {
    const create = vi.fn(async () => link);
    renderDialog({ copy: async () => true, create, list: async () => ({ available: true, items: [] }) });

    fireEvent.click(await screen.findByRole("radio", { name: "Original" }));
    fireEvent.click(screen.getByRole("radio", { name: "1 día" }));
    fireEvent.click(screen.getByRole("button", { name: "Crear enlace" }));

    await waitFor(() =>
      expect(create).toHaveBeenCalledWith("asset_1", { lang: "es", quality: "original", ttlDays: 1 }),
    );
  });

  it("offers only the standard size for formats a browser cannot show", async () => {
    renderDialog({ list: async () => ({ available: true, items: [] }) }, { ...photo, mimeType: "image/heic" });

    expect(await screen.findByText(/se comparte en tamaño estándar/)).toBeInTheDocument();
    expect(screen.queryByRole("radio", { name: "Original" })).not.toBeInTheDocument();
  });

  it("opens on the live link when the photo already has one", async () => {
    renderDialog({ list: async () => ({ available: true, items: [link] }) });

    expect(await screen.findByRole("textbox", { name: "Enlace" })).toHaveValue(link.url);
    expect(screen.queryByRole("button", { name: "Crear enlace" })).not.toBeInTheDocument();
  });

  it("asks once more before deleting, then closes", async () => {
    const remove = vi.fn(async () => undefined);
    const onClose = renderDialog({ list: async () => ({ available: true, items: [link] }), remove });

    fireEvent.click(await screen.findByRole("button", { name: "Borrar enlace" }));
    expect(remove).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "¿Borrar? Nadie podrá abrirlo" }));

    await waitFor(() => expect(remove).toHaveBeenCalledWith(link.id));
    expect(onClose).toHaveBeenCalled();
  });

  it("explains the daily limit in plain words", async () => {
    const create = vi.fn(async () => {
      throw new ApiError("limit", 429, { error: { code: "public_link_daily_limit" } });
    });
    renderDialog({ create, list: async () => ({ available: true, items: [] }) });

    fireEvent.click(await screen.findByRole("button", { name: "Crear enlace" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("Creaste muchos enlaces hoy");
  });
});

describe("formatLinkExpiry", () => {
  const now = Date.parse("2027-01-01T10:00:00Z");

  it("counts days, then hours, then minutes", () => {
    expect(formatLinkExpiry("2027-01-08T10:00:00Z", now)).toMatch(/^Caduca en 7 días · /);
    expect(formatLinkExpiry("2027-01-02T10:00:00Z", now)).toMatch(/^Caduca en 24 h · /);
    expect(formatLinkExpiry("2027-01-01T10:20:00Z", now)).toMatch(/^Caduca en unos minutos · /);
  });

  it("sends a video without a size choice and says it goes in 720p", async () => {
    const create = vi.fn(async () => ({ ...link, kind: "video" as const }));
    renderDialog(
      { copy: async () => true, create, list: async () => ({ available: true, items: [] }) },
      { id: "video_1", kind: "video", mimeType: "video/quicktime", name: "cumple.mov" },
    );

    expect(await screen.findByText(/Se envía en 720p/)).toBeInTheDocument();
    expect(screen.queryByRole("radio", { name: "Original" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Crear enlace" }));
    await waitFor(() =>
      expect(create).toHaveBeenCalledWith("video_1", { lang: "es", quality: "standard", ttlDays: 7 }),
    );
    expect(await screen.findByText(/verá el video en su navegador/)).toBeInTheDocument();
  });

  it("shares an album as one link and looks its live link up by album", async () => {
    const createAlbum = vi.fn(async () => ({ ...link, asset_ids: ["a", "b"], kind: "album" as const }));
    const list = vi.fn(async () => ({ available: true, items: [] }));
    renderDialog(
      { copy: async () => true, createAlbum, list },
      { albumId: "album_1", assetIds: ["a", "b"], id: "album_1", kind: "album", name: "Viaje" },
    );

    expect(await screen.findByText("2 elementos")).toBeInTheDocument();
    expect(list).toHaveBeenCalledWith(undefined, undefined, "album_1");
    fireEvent.click(screen.getByRole("radio", { name: "1 día" }));
    fireEvent.click(screen.getByRole("button", { name: "Crear enlace" }));
    await waitFor(() =>
      expect(createAlbum).toHaveBeenCalledWith({
        albumId: "album_1",
        assetIds: ["a", "b"],
        lang: "es",
        title: "Viaje",
        ttlDays: 1,
      }),
    );
  });

  it("refuses a selection of more than fifty items before sending anything", async () => {
    const createAlbum = vi.fn();
    const assetIds = Array.from({ length: 51 }, (_, index) => `asset_${index}`);
    renderDialog(
      { copy: async () => true, createAlbum, list: async () => ({ available: true, items: [] }) },
      { albumId: null, assetIds, id: "selection", kind: "album", name: "51 elementos", photos: 51, videos: 0 },
    );

    expect(await screen.findByText("51 fotos")).toBeInTheDocument();
    expect(screen.getByRole("alert")).toHaveTextContent("hasta 50 fotos y videos");
    expect(screen.getByRole("button", { name: "Crear enlace" })).toBeDisabled();
  });
});
