import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { clearToasts } from "../../components/Toast";
import { FavoritesPage } from "../../features/favorites/FavoritesPage";
import { makePhotoAsset as asset, makePhotosApi as photosApiMock } from "../photos/fixtures";

describe("FavoritesPage", () => {
  afterEach(() => act(() => clearToasts()));

  it("shows the server's favorites view with its own title and no filter chips or uploads", async () => {
    const getTimeline = vi.fn().mockResolvedValue({
      groups: [{ assets: [asset({ favorite: true })], date: "2026-06-20" }],
      next_cursor: null,
    });
    const getTimelineIndex = vi.fn().mockResolvedValue({ months: [] });

    render(<FavoritesPage api={photosApiMock({ getTimeline, getTimelineIndex })} />);

    expect(screen.getByRole("heading", { level: 1, name: "Favoritos" })).toBeInTheDocument();
    expect(screen.getByText("Fotos y videos marcados para acceso rápido.")).toBeInTheDocument();
    expect(await screen.findByRole("gridcell", { name: "playa.jpg" })).toBeInTheDocument();
    expect(getTimeline).toHaveBeenCalledWith(expect.objectContaining({ filter: "favorites" }));
    expect(getTimelineIndex).toHaveBeenCalledWith("favorites");
    expect(screen.queryByRole("button", { name: "Importar de Telegram…" })).not.toBeInTheDocument();
  });

  it("explains how to add favorites when there are none", async () => {
    render(<FavoritesPage api={photosApiMock()} />);

    expect(await screen.findByRole("heading", { name: "No hay favoritos" })).toBeInTheDocument();
    expect(screen.getByText("Marca fotos o videos como favoritos para verlos aquí.")).toBeInTheDocument();
  });

  it("drops a photo from the list as soon as it stops being a favorite", async () => {
    const getTimelineIndex = vi.fn().mockResolvedValue({ months: [] });
    const api = photosApiMock({
      getTimeline: vi.fn().mockResolvedValue({
        groups: [{ assets: [asset({ favorite: true })], date: "2026-06-20" }],
        next_cursor: null,
      }),
      getTimelineIndex,
      toggleFavorite: vi.fn().mockResolvedValue(asset({ favorite: false })),
    });

    render(<FavoritesPage api={api} />);

    fireEvent.click(await screen.findByRole("gridcell", { name: "playa.jpg" }));
    fireEvent.click(await screen.findByRole("button", { name: "Quitar favorito" }));

    await waitFor(() => expect(api.toggleFavorite).toHaveBeenCalledWith("asset_1", false));
    await waitFor(() => expect(screen.queryByRole("gridcell", { name: "playa.jpg" })).not.toBeInTheDocument());
    expect(getTimelineIndex.mock.calls.length).toBeGreaterThan(1);
  });

  it("keeps photos that are still favorites after the toggle", async () => {
    const api = photosApiMock({
      getTimeline: vi.fn().mockResolvedValue({
        groups: [{ assets: [asset({ favorite: true })], date: "2026-06-20" }],
        next_cursor: null,
      }),
      // The server answers with the photo still marked (e.g. a concurrent toggle elsewhere).
      toggleFavorite: vi.fn().mockResolvedValue(asset({ favorite: true })),
    });

    render(<FavoritesPage api={api} />);

    fireEvent.click(await screen.findByRole("gridcell", { name: "playa.jpg" }));
    fireEvent.click(await screen.findByRole("button", { name: "Quitar favorito" }));

    await waitFor(() => expect(api.toggleFavorite).toHaveBeenCalled());
    expect(screen.getByRole("gridcell", { name: "playa.jpg" })).toBeInTheDocument();
  });
});
