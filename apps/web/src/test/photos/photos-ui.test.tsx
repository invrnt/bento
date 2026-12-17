import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Album, AlbumsApi } from "../../api/albums";
import type { PhotoTimelineGroup } from "../../api/photos";
import { clearToasts, ToastViewport } from "../../components/Toast";
import { AlbumDetailPage } from "../../features/albums/AlbumDetailPage";
import { AlbumsPage } from "../../features/albums/AlbumsPage";
import { PhotoLightbox } from "../../features/photos/PhotoLightbox";
import { PhotosPage } from "../../features/photos/PhotosPage";
import { PhotoTimeline } from "../../features/photos/PhotoTimeline";
import type { SelectionState } from "../../features/photos/timeline/selection";
import { emptySelection } from "../../features/photos/timeline/selection";
import type { TimelineQuery } from "../../features/photos/timeline/useTimeline";
import { makePhotoAsset as asset, makePhotosApi as photosApiMock } from "./fixtures";

describe("Photos UI", () => {
  afterEach(() => act(() => clearToasts()));

  it("renders timeline groups by month and day", () => {
    render(
      <PhotoTimeline
        months={[
          { count: 1, first_cursor: "cursor_june", month: "2026-06" },
          { count: 1, first_cursor: "cursor_may", month: "2026-05" },
        ]}
        onOpen={vi.fn()}
        onSelectDay={vi.fn()}
        onTrash={vi.fn()}
        resetKey="all"
        selection={gridSelection()}
        timeline={timelineQuery([
          { assets: [asset({ id: "asset_1", filename: "playa.jpg" })], date: "2026-06-20" },
          {
            assets: [asset({ id: "asset_2", filename: "cena.jpg", taken_local: "2026-05-01T09:00:00.000000" })],
            date: "2026-05-01",
          },
        ])}
      />,
    );

    expect(screen.getByRole("heading", { level: 2, name: "junio de 2026" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: /20 de junio de 2026/i })).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 2, name: "mayo de 2026" })).toBeInTheDocument();
    expect(screen.getByRole("gridcell", { name: "playa.jpg" })).toBeInTheDocument();
    expect(screen.getByRole("gridcell", { name: "cena.jpg" })).toBeInTheDocument();
    expect(screen.queryByText("Miniatura lista")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Marcar favorito" })).not.toBeInTheDocument();
  });

  it("lays tiles out in justified rows that keep each photo's aspect ratio", () => {
    render(
      <PhotoTimeline
        months={[{ count: 2, first_cursor: "cursor_june", month: "2026-06" }]}
        onOpen={vi.fn()}
        onSelectDay={vi.fn()}
        onTrash={vi.fn()}
        resetKey="all"
        selection={gridSelection()}
        timeline={timelineQuery([
          {
            assets: [
              asset({ filename: "paisaje.jpg", height: 1080, id: "asset_wide", width: 1920 }),
              asset({ filename: "retrato.jpg", height: 1920, id: "asset_tall", width: 1080 }),
            ],
            date: "2026-06-20",
          },
        ])}
      />,
    );

    const wide = screen.getByRole("gridcell", { name: "paisaje.jpg" });
    const tall = screen.getByRole("gridcell", { name: "retrato.jpg" });
    const box = (cell: HTMLElement) => ({
      height: Number.parseFloat(cell.style.height),
      left: Number.parseFloat(cell.style.left),
      width: Number.parseFloat(cell.style.width),
    });

    expect(wide.closest('[role="row"]')).toBe(tall.closest('[role="row"]'));
    expect(box(wide).height).toBeGreaterThan(0);
    expect(box(wide).height).toBeCloseTo(box(tall).height, 0);
    expect(box(wide).width).toBeGreaterThan(box(tall).width);
    expect(box(wide).width / box(wide).height).toBeCloseTo(1920 / 1080, 1);
    expect(box(tall).left).toBeGreaterThanOrEqual(box(wide).left + box(wide).width);
  });

  it("gives small days a shared row, each with its own header", () => {
    render(
      <PhotoTimeline
        months={[{ count: 2, first_cursor: "cursor_june", month: "2026-06" }]}
        onOpen={vi.fn()}
        onSelectDay={vi.fn()}
        onTrash={vi.fn()}
        resetKey="all"
        selection={gridSelection()}
        timeline={timelineQuery([
          { assets: [asset({ filename: "playa.jpg", id: "asset_1" })], date: "2026-06-20" },
          {
            assets: [asset({ filename: "cena.jpg", id: "asset_2", taken_local: "2026-06-19T21:00:00.000000" })],
            date: "2026-06-19",
          },
        ])}
      />,
    );

    const first = screen.getByRole("gridcell", { name: "playa.jpg" });
    const second = screen.getByRole("gridcell", { name: "cena.jpg" });
    expect(first.closest('[role="row"]')).toBe(second.closest('[role="row"]'));
    expect(screen.getAllByRole("rowheader")).toHaveLength(3);
    expect(screen.getByRole("heading", { name: /20 de junio de 2026/i })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: /19 de junio de 2026/i })).toBeInTheDocument();
  });

  it("selects a whole day from its header even when the day spans several rows", () => {
    const photos = Array.from({ length: 14 }, (_, index) =>
      asset({ filename: `foto-${index}.jpg`, id: `asset_${index}` }),
    );
    const onSelectDay = vi.fn();
    const timeline = timelineQuery([{ assets: photos, date: "2026-06-20" }]);
    const props = {
      months: [{ count: 14, first_cursor: "cursor_june", month: "2026-06" }],
      onOpen: vi.fn(),
      onSelectDay,
      onTrash: vi.fn(),
      resetKey: "all",
      timeline,
    };
    const { rerender } = render(
      <PhotoTimeline {...props} selection={gridSelection(selectionOf(["asset_0", "asset_13"]))} />,
    );

    const rows = new Set(screen.getAllByRole("gridcell").map((cell) => cell.closest('[role="row"]')));
    expect(rows.size).toBeGreaterThan(1);
    const checkboxes = screen.getAllByRole("checkbox", { name: /Seleccionar todo el/ });
    expect(checkboxes).toHaveLength(1);
    expect((checkboxes[0] as HTMLInputElement).indeterminate).toBe(true);
    expect(checkboxes[0]).not.toBeChecked();

    fireEvent.click(checkboxes[0]);
    expect(onSelectDay).toHaveBeenCalledWith("2026-06-20", true);

    rerender(<PhotoTimeline {...props} selection={gridSelection(selectionOf(photos.map((photo) => photo.id)))} />);
    expect(screen.getByRole("checkbox", { name: /Seleccionar todo el/ })).toBeChecked();
  });

  it("packs the Photos header into one toolbar with the filter chips inline", async () => {
    render(<PhotosPage api={photosApiMock({ getTimeline: twoPhotoTimeline() })} />);

    const header = screen.getByRole("heading", { level: 1, name: "Fotos" }).closest("header") as HTMLElement;
    expect(within(header).getByRole("group", { name: "Filtrar fotos" })).toBeInTheDocument();
    // The app's search box is the only one: the page has none of its own.
    expect(screen.queryByRole("searchbox")).not.toBeInTheDocument();
    expect(within(header).getByRole("button", { name: "Importar" })).toHaveAttribute("aria-haspopup", "menu");
    expect(within(header).getByText("Tus imágenes y videos, ordenados por fecha.")).toHaveClass("sr-only");

    await selectWithCtrl("playa.jpg");
    expect(within(header).getByRole("toolbar", { name: "Acciones para la selección" })).toBeInTheDocument();
    expect(within(header).queryByRole("group", { name: "Filtrar fotos" })).not.toBeInTheDocument();
  });

  it("closes the lightbox with Escape and restores focus", async () => {
    render(<LightboxHarness />);

    const opener = screen.getByRole("button", { name: "Abrir" });
    opener.focus();
    fireEvent.click(opener);

    expect(screen.getByRole("dialog", { name: "playa.jpg" })).toBeInTheDocument();

    fireEvent.keyDown(document, { key: "Escape" });

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(opener).toHaveFocus();
  });

  it("calls the favorite API when toggling a photo", async () => {
    const api = photosApiMock({
      getTimeline: vi.fn().mockResolvedValue({
        groups: [{ assets: [asset({ favorite: false })], date: "2026-06-20" }],
        next_cursor: null,
      }),
      toggleFavorite: vi.fn().mockResolvedValue(asset({ favorite: true })),
    });

    render(<PhotosPage api={api} />);

    fireEvent.click(await screen.findByRole("gridcell", { name: "playa.jpg" }));
    fireEvent.click(await screen.findByRole("button", { name: "Marcar favorito" }));

    await waitFor(() => expect(api.toggleFavorite).toHaveBeenCalledWith("asset_1", true));
  });

  it("creates an album and shows it through the timeline, with removal from the album", async () => {
    const createdAlbum = album();
    const api = albumsApiMock({
      createAlbum: vi.fn().mockResolvedValue(createdAlbum),
      getAlbum: vi.fn().mockResolvedValue(createdAlbum),
      listAlbums: vi.fn().mockResolvedValue({ albums: [], next_cursor: null }),
      removeAlbumItem: vi.fn().mockResolvedValue(album({ asset_ids: [] })),
    });

    const { unmount } = render(<AlbumsPage api={api} />);

    await screen.findByRole("heading", { name: "No hay álbumes" });
    fireEvent.change(screen.getByLabelText("Nuevo álbum"), { target: { value: "Viaje" } });
    fireEvent.click(screen.getByRole("button", { name: "Crear álbum" }));

    await waitFor(() => expect(api.createAlbum).toHaveBeenCalledWith("Viaje"));
    unmount();

    const photos = photosApiMock({
      getTimeline: vi
        .fn()
        .mockResolvedValue({ groups: [{ assets: [asset()], date: "2026-06-20" }], next_cursor: null }),
    });
    render(<AlbumDetailPage albumId="album_1" api={api} photosApi={photos} />);

    const header = (await screen.findByRole("heading", { name: "Viaje" })).closest("header") as HTMLElement;
    expect(within(header).getByText("1 elemento")).toBeInTheDocument();
    fireEvent.contextMenu(await screen.findByRole("gridcell", { name: "playa.jpg" }));
    expect(photos.getTimeline).toHaveBeenCalledWith(expect.objectContaining({ filter: "album:album_1" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Quitar del álbum" }));

    await waitFor(() => expect(api.removeAlbumItem).toHaveBeenCalledWith("album_1", "asset_1"));
    await waitFor(() => expect(screen.queryByRole("gridcell", { name: "playa.jpg" })).not.toBeInTheDocument());
    expect(await within(header).findByText("0 elementos")).toBeInTheDocument();
  });

  it("renders a basic video viewer in the lightbox", () => {
    render(
      <PhotoLightbox
        asset={asset({ filename: "clip.mp4", kind: "video", mime_type: "video/mp4" })}
        onClose={vi.fn()}
        onToggleFavorite={vi.fn()}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: "clip.mp4" });
    const video = dialog.querySelector("video");
    expect(video).toHaveAttribute("src", "/api/assets/asset_1/content");
    expect(video?.closest("[data-video-player]")).not.toBeNull();
    // The box has its final size before any frame loads: 1920x1080 fitted to jsdom's 1024x768 window.
    const box = dialog.querySelector<HTMLElement>("[data-media-box]");
    expect(box?.style.width).toBe("864px");
    expect(box?.style.height).toBe("486px");
  });

  it("plays a video's playback copy unless its original is on this device", () => {
    const video = { filename: "clip.mp4", kind: "video" as const, mime_type: "video/mp4" };
    const playback_url = "/api/assets/asset_1/playback";
    const { rerender } = render(
      <PhotoLightbox
        asset={asset({ ...video, locally_available: false, playback_url })}
        onClose={vi.fn()}
        onToggleFavorite={vi.fn()}
      />,
    );
    const player = () => screen.getByRole("dialog").querySelector("video");
    expect(player()).toHaveAttribute("src", "/api/assets/asset_1/playback");

    rerender(
      <PhotoLightbox
        asset={asset({ ...video, locally_available: true, playback_url })}
        onClose={vi.fn()}
        onToggleFavorite={vi.fn()}
      />,
    );
    expect(player()).toHaveAttribute("src", "/api/assets/asset_1/content");

    rerender(
      <PhotoLightbox
        asset={asset({ ...video, locally_available: false, playback_url: null })}
        onClose={vi.fn()}
        onToggleFavorite={vi.fn()}
      />,
    );
    expect(player()).toHaveAttribute("src", "/api/assets/asset_1/content");
  });

  it("falls back to the original when the playback copy fails, and downloads the original", () => {
    render(
      <PhotoLightbox
        asset={asset({
          filename: "clip.mp4",
          kind: "video",
          locally_available: false,
          mime_type: "video/mp4",
          playback_url: "/api/assets/asset_1/playback",
        })}
        onClose={vi.fn()}
        onToggleFavorite={vi.fn()}
      />,
    );
    const dialog = screen.getByRole("dialog", { name: "clip.mp4" });
    const video = dialog.querySelector("video") as HTMLVideoElement;

    fireEvent.error(video);

    expect(video).toHaveAttribute("src", "/api/assets/asset_1/content");
    expect(within(dialog).queryByRole("alert")).not.toBeInTheDocument();
    const downloads = Array.from(dialog.querySelectorAll("a[href]")).map((link) => link.getAttribute("href"));
    expect(downloads).toContain("/api/assets/asset_1/download");
    expect(downloads.some((href) => href?.includes("/playback"))).toBe(false);
  });

  it("stacks the cached thumbnail under the sharp preview in a sized box", () => {
    render(<PhotoLightbox asset={asset()} onClose={vi.fn()} onToggleFavorite={vi.fn()} />);

    const dialog = screen.getByRole("dialog", { name: "playa.jpg" });
    const box = dialog.querySelector<HTMLElement>("[data-media-box]");
    expect(box?.style.width).toBe("864px");
    expect(box?.style.height).toBe("486px");

    const thumbnail = dialog.querySelector('img[data-layer="thumbnail"]');
    expect(thumbnail?.getAttribute("src")).toContain("size=256");
    const preview = screen.getByRole("img", { name: "playa.jpg" });
    expect(preview).toHaveAttribute("data-layer", "preview");
    expect(preview.getAttribute("src")).toContain("/preview.jpg");
    expect(preview).toHaveClass("opacity-0");

    fireEvent.load(preview);
    expect(preview).toHaveClass("opacity-100");
  });

  it("zooms a photo with the wheel, double click and keys, loading the original once zoomed", () => {
    render(<PhotoLightbox asset={asset()} onClose={vi.fn()} onToggleFavorite={vi.fn()} />);

    const dialog = screen.getByRole("dialog", { name: "playa.jpg" });
    const layer = dialog.querySelector<HTMLElement>("[data-zoom-layer]") as HTMLElement;
    expect(layer.style.transform).toBe("");
    expect(dialog.querySelector('img[data-layer="original"]')).toBeNull();

    expect(fireEvent.wheel(layer, { ctrlKey: true, deltaY: -50 })).toBe(false);
    expect(layer).toHaveAttribute("data-zoomed");
    const original = dialog.querySelector('img[data-layer="original"]') as HTMLImageElement;
    expect(original.getAttribute("src")).toBe("/api/assets/asset_1/download");
    expect(original).toHaveClass("opacity-0");
    fireEvent.load(original);
    expect(original).toHaveClass("opacity-100");

    fireEvent.doubleClick(layer);
    expect(layer.style.transform).toBe("");
    fireEvent.doubleClick(layer);
    expect(layer.style.transform).toMatch(/scale\(2\.5\)/);
    fireEvent.keyDown(document, { key: "0" });
    expect(layer).not.toHaveAttribute("data-zoomed");
    fireEvent.keyDown(document, { key: "+" });
    expect(layer.style.transform).toMatch(/scale\(1\.5\)/);
    fireEvent.keyDown(document, { key: "-" });
    expect(layer.style.transform).toBe("");
  });

  it("starts the next photo at fit and keeps small or undecodable originals unloaded", () => {
    const { rerender } = render(
      <PhotoLightbox asset={asset({ height: 900, width: 1200 })} onClose={vi.fn()} onToggleFavorite={vi.fn()} />,
    );
    const layer = () => screen.getByRole("dialog").querySelector<HTMLElement>("[data-zoom-layer]") as HTMLElement;

    fireEvent.keyDown(document, { key: "+" });
    expect(layer()).toHaveAttribute("data-zoomed");
    expect(screen.getByRole("dialog").querySelector('img[data-layer="original"]')).toBeNull();

    rerender(
      <PhotoLightbox
        asset={asset({ filename: "foto.heic", id: "asset_2", mime_type: "image/heic" })}
        onClose={vi.fn()}
        onToggleFavorite={vi.fn()}
      />,
    );
    expect(layer()).not.toHaveAttribute("data-zoomed");
    fireEvent.keyDown(document, { key: "+" });
    expect(screen.getByRole("dialog").querySelector('img[data-layer="original"]')).toBeNull();
  });

  it("swaps the photo box for a quarter-turn rotation", () => {
    render(<PhotoLightbox asset={asset({ rotation: 90 })} onClose={vi.fn()} onToggleFavorite={vi.fn()} />);

    const box = screen.getByRole("dialog").querySelector<HTMLElement>("[data-media-box]");
    // On screen 1080x1920 fitted to 864x624 is 351x624; the element is that footprint before the 90° turn.
    expect(box?.style.width).toBe("624px");
    expect(box?.style.height).toBe("351px");
    expect(box?.style.transform).toBe("rotate(90deg)");
  });

  it("announces a slow preview with a spinner", () => {
    vi.useFakeTimers();
    try {
      render(<PhotoLightbox asset={asset()} onClose={vi.fn()} onToggleFavorite={vi.fn()} />);
      expect(screen.queryByRole("status")).not.toBeInTheDocument();

      act(() => {
        vi.advanceTimersByTime(450);
      });
      expect(screen.getByRole("status")).toHaveTextContent("Cargando foto…");

      fireEvent.load(screen.getByRole("img", { name: "playa.jpg" }));
      expect(screen.queryByRole("status")).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });

  it("pages with the arrow keys except from the video player's sliders", () => {
    const onNext = vi.fn();
    const onPrevious = vi.fn();
    render(
      <PhotoLightbox
        asset={asset({ filename: "clip.mp4", kind: "video", mime_type: "video/mp4" })}
        onClose={vi.fn()}
        onNext={onNext}
        onPrevious={onPrevious}
        onToggleFavorite={vi.fn()}
      />,
    );

    const slider = screen
      .getByRole("dialog")
      .querySelector<HTMLElement>('[data-video-player] input[type="range"], [data-video-player] [role="slider"]');
    expect(slider).not.toBeNull();
    fireEvent.keyDown(slider as HTMLElement, { key: "ArrowRight" });
    fireEvent.keyDown(slider as HTMLElement, { key: "ArrowLeft" });
    expect(onNext).not.toHaveBeenCalled();
    expect(onPrevious).not.toHaveBeenCalled();

    fireEvent.keyDown(document, { key: "ArrowRight" });
    fireEvent.keyDown(document, { key: "ArrowLeft" });
    expect(onNext).toHaveBeenCalledTimes(1);
    expect(onPrevious).toHaveBeenCalledTimes(1);
  });

  it("warms the neighbours' previews once the current one loads", async () => {
    const created: string[] = [];
    class FakeImage {
      decoding = "";
      onerror: (() => void) | null = null;
      onload: (() => void) | null = null;
      get src() {
        return created.at(-1) ?? "";
      }
      set src(value: string) {
        created.push(value);
      }
      decode() {
        return Promise.resolve();
      }
    }
    vi.stubGlobal("Image", FakeImage);
    try {
      render(
        <PhotoLightbox
          asset={asset()}
          onClose={vi.fn()}
          onToggleFavorite={vi.fn()}
          preload={[
            asset({ id: "asset_next", preview_url: "/api/assets/asset_next/preview" }),
            asset({ id: "asset_previous", kind: "video", preview_url: "/api/assets/asset_previous/preview" }),
          ]}
        />,
      );
      expect(created).toEqual([]);

      fireEvent.load(screen.getByRole("img", { name: "playa.jpg" }));

      await waitFor(() =>
        expect(created).toEqual(["/api/assets/asset_next/preview", "/api/assets/asset_previous/preview"]),
      );
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("requests the first megabyte of the next and previous videos' playback copies", async () => {
    class FakeImage {
      decoding = "";
      onerror: (() => void) | null = null;
      onload: (() => void) | null = null;
      src = "";
      decode() {
        return Promise.resolve();
      }
    }
    const fetchMock = vi.fn(async () => ({ arrayBuffer: async () => new ArrayBuffer(0), status: 206 }));
    vi.stubGlobal("Image", FakeImage);
    vi.stubGlobal("fetch", fetchMock);
    const streaming = (id: string) =>
      asset({ id, kind: "video", locally_available: false, playback_url: `/api/assets/${id}/playback` });
    try {
      render(
        <PhotoLightbox
          asset={asset()}
          onClose={vi.fn()}
          onToggleFavorite={vi.fn()}
          position={{ index: 2, total: 5 }}
          preload={[
            streaming("asset_next"),
            streaming("asset_previous"),
            streaming("asset_after_next"),
            streaming("asset_before_previous"),
          ]}
        />,
      );
      expect(fetchMock).not.toHaveBeenCalled();

      fireEvent.load(screen.getByRole("img", { name: "playa.jpg" }));

      await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2));
      expect(fetchMock.mock.calls).toEqual([
        [
          "/api/assets/asset_next/playback",
          expect.objectContaining({ headers: { Range: "bytes=0-1048575" }, priority: "low" }),
        ],
        [
          "/api/assets/asset_previous/playback",
          expect.objectContaining({ headers: { Range: "bytes=0-1048575" }, priority: "low" }),
        ],
      ]);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("offers Open, sharing and delete from a photo's context menu", async () => {
    const listChats = vi.fn(async () => ({ items: [{ id: 1, kind: "saved" as const, title: "Saved Messages" }] }));
    const api = photosApiMock({
      getTimeline: vi
        .fn()
        .mockResolvedValue({ groups: [{ assets: [asset()], date: "2026-06-20" }], next_cursor: null }),
    });
    render(<PhotosPage api={api} shareApi={{ listChats }} />);

    fireEvent.contextMenu(await screen.findByRole("gridcell", { name: "playa.jpg" }));
    expect(await screen.findByRole("menuitem", { name: "Abrir" })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Eliminar" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("menuitem", { name: "Enviar por Telegram…" }));

    const dialog = await screen.findByRole("dialog", { name: "Enviar por Telegram" });
    expect(within(dialog).getByText("playa.jpg")).toBeInTheDocument();
  });

  it("acts on the whole selection when right-clicking a selected photo", async () => {
    const bulkAction = vi.fn(async () => ({ count: 2 }));
    render(
      <>
        <PhotosPage api={photosApiMock({ bulkAction, getTimeline: twoPhotoTimeline() })} />
        <ToastViewport />
      </>,
    );

    await selectWithCtrl("playa.jpg", "cena.jpg");
    fireEvent.contextMenu(screen.getByRole("gridcell", { name: "playa.jpg" }));

    const menu = await screen.findByRole("menu", { name: "Acciones para playa.jpg" });
    expect(within(menu).getByText("2 seleccionados")).toBeInTheDocument();
    expect(within(menu).queryByRole("menuitem", { name: "Abrir" })).not.toBeInTheDocument();
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Añadir a favoritos" }));

    await waitFor(() =>
      expect(bulkAction).toHaveBeenCalledWith({
        action: "favorite",
        asset_ids: ["asset_1", "asset_2"],
        selection_id: null,
      }),
    );
    expect(await screen.findByText("2 fotos marcadas como favoritas")).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("toolbar", { name: "Acciones para la selección" })).toBeNull());

    await selectWithCtrl("playa.jpg", "cena.jpg");
    fireEvent.contextMenu(screen.getByRole("gridcell", { name: "cena.jpg" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Eliminar" }));

    await waitFor(() =>
      expect(bulkAction).toHaveBeenCalledWith({ action: "trash", asset_ids: ["asset_1", "asset_2"] }),
    );
  });

  it("adds the selection to an album from the context submenu", async () => {
    const bulkAction = vi.fn(async () => ({ count: 2 }));
    const albums = albumsApiMock({
      listAlbums: vi.fn().mockResolvedValue({ albums: [album()], next_cursor: null }),
    });
    render(
      <>
        <PhotosPage albumsApi={albums} api={photosApiMock({ bulkAction, getTimeline: twoPhotoTimeline() })} />
        <ToastViewport />
      </>,
    );

    await selectWithCtrl("playa.jpg", "cena.jpg");
    fireEvent.contextMenu(screen.getByRole("gridcell", { name: "cena.jpg" }));
    const submenu = await screen.findByRole("menuitem", { name: "Añadir a álbum" });
    await waitFor(() => expect(albums.listAlbums).toHaveBeenCalled());
    fireEvent.keyDown(submenu, { key: "ArrowRight" });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Viaje" }));

    await waitFor(() =>
      expect(bulkAction).toHaveBeenCalledWith({
        action: "add_to_album",
        album_id: "album_1",
        asset_ids: ["asset_1", "asset_2"],
        selection_id: null,
      }),
    );
    expect(await screen.findByText("2 añadidos a «Viaje»")).toBeInTheDocument();
  });

  it("drops the selection when right-clicking a photo outside it", async () => {
    render(<PhotosPage api={photosApiMock({ getTimeline: twoPhotoTimeline() })} />);

    await selectWithCtrl("cena.jpg");
    expect(screen.getByRole("toolbar", { name: "Acciones para la selección" })).toBeInTheDocument();
    fireEvent.contextMenu(screen.getByRole("gridcell", { name: "playa.jpg" }));

    expect(await screen.findByRole("menuitem", { name: "Abrir" })).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("toolbar", { name: "Acciones para la selección" })).toBeNull());
    fireEvent.click(screen.getByRole("menuitem", { name: "Seleccionar" }));
    expect(await screen.findByRole("toolbar", { name: "Acciones para la selección" })).toBeInTheDocument();
    expect(screen.getByText("1 seleccionado")).toBeInTheDocument();
  });

  it("downloads and opens a photo from its context menu", async () => {
    const open = vi.spyOn(window, "open").mockImplementation(() => null);
    render(<PhotosPage api={photosApiMock({ getTimeline: twoPhotoTimeline() })} />);

    fireEvent.contextMenu(await screen.findByRole("gridcell", { name: "playa.jpg" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Descargar" }));
    expect(open).toHaveBeenCalledWith(
      expect.stringContaining("/assets/asset_1/download"),
      "_blank",
      "noopener,noreferrer",
    );
    open.mockRestore();

    fireEvent.contextMenu(screen.getByRole("gridcell", { name: "playa.jpg" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Abrir" }));
    expect(await screen.findByRole("dialog", { name: "playa.jpg" })).toBeInTheDocument();
  });

  it("moves a photo to trash from the viewer and undoes it", async () => {
    const getTimeline = vi
      .fn()
      .mockResolvedValueOnce({
        groups: [{ assets: [asset(), asset({ filename: "cena.jpg", id: "asset_2" })], date: "2026-06-20" }],
        next_cursor: null,
      })
      .mockResolvedValueOnce({
        groups: [{ assets: [asset({ filename: "cena.jpg", id: "asset_2" })], date: "2026-06-20" }],
        next_cursor: null,
      })
      .mockResolvedValue({
        groups: [{ assets: [asset(), asset({ filename: "cena.jpg", id: "asset_2" })], date: "2026-06-20" }],
        next_cursor: null,
      });
    const bulkAction = vi.fn(async () => ({ count: 1 }));
    const restoreFromTrash = vi.fn(async () => ({ restored: 1 }));
    render(
      <>
        <PhotosPage api={photosApiMock({ bulkAction, getTimeline })} restoreFromTrash={restoreFromTrash} />
        <ToastViewport />
      </>,
    );

    fireEvent.click(await screen.findByRole("gridcell", { name: "playa.jpg" }));
    fireEvent.click(
      within(screen.getByRole("dialog", { name: "playa.jpg" })).getByRole("button", { name: "Eliminar" }),
    );

    await waitFor(() => expect(bulkAction).toHaveBeenCalledWith({ action: "trash", asset_ids: ["asset_1"] }));
    expect(await screen.findByRole("dialog", { name: "cena.jpg" })).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("gridcell", { name: "playa.jpg" })).not.toBeInTheDocument());

    fireEvent.click(await screen.findByRole("button", { name: "Deshacer" }));
    await waitFor(() => expect(restoreFromTrash).toHaveBeenCalledWith(["asset_1"]));
    expect(await screen.findByRole("gridcell", { name: "playa.jpg" })).toBeInTheDocument();
  });

  it("asks the server for favorites instead of filtering loaded items", async () => {
    const getTimeline = vi.fn().mockResolvedValue({
      groups: [{ assets: [asset({ favorite: true })], date: "2026-06-20" }],
      next_cursor: null,
    });
    const getTimelineIndex = vi.fn().mockResolvedValue({ months: [] });
    render(<PhotosPage api={photosApiMock({ getTimeline, getTimelineIndex })} />);

    await screen.findByRole("gridcell", { name: "playa.jpg" });
    expect(getTimeline).toHaveBeenLastCalledWith(expect.objectContaining({ filter: "all" }));

    fireEvent.click(screen.getByRole("button", { name: "Favoritos" }));

    await waitFor(() => expect(getTimeline).toHaveBeenLastCalledWith(expect.objectContaining({ filter: "favorites" })));
    expect(getTimelineIndex).toHaveBeenLastCalledWith("favorites");
  });

  it("loads a fixed favorites view straight from the server filter", async () => {
    const getTimeline = vi.fn().mockResolvedValue({ groups: [], next_cursor: null });
    render(<PhotosPage api={photosApiMock({ getTimeline })} fixedFilter="favorites" />);

    await waitFor(() => expect(getTimeline).toHaveBeenCalledWith(expect.objectContaining({ filter: "favorites" })));
    expect(screen.queryByRole("button", { name: "Favoritos" })).not.toBeInTheDocument();
  });

  it("opens the Telegram import from the Photos header", async () => {
    const listChats = vi.fn(async () => ({ items: [] }));
    render(<PhotosPage api={photosApiMock({})} importApi={{ listChats }} />);

    fireEvent.click(screen.getByRole("button", { name: "Importar" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Importar de Telegram…" }));

    expect(await screen.findByRole("dialog", { name: "Importar de Telegram" })).toBeInTheDocument();
    expect(await screen.findByText("Todavía no hay chats recientes.")).toBeInTheDocument();
  });

  it("opens the Google Photos import from the Photos header menu", async () => {
    const list = vi.fn(async () => ({ imports: [] }));
    const takeoutApi = { act: vi.fn(), get: vi.fn(), list, preview: vi.fn(), start: vi.fn() };
    render(<PhotosPage api={photosApiMock({})} takeoutApi={takeoutApi} />);

    fireEvent.click(screen.getByRole("button", { name: "Importar" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Importar desde Google Fotos…" }));

    expect(await screen.findByRole("dialog", { name: "Importar desde Google Fotos" })).toBeInTheDocument();
    expect(await screen.findByRole("heading", { name: "Cómo conseguir tu exportación" })).toBeInTheDocument();
    expect(list).toHaveBeenCalledTimes(1);
  });

  it("shows what a search finds in the photo grid, in place of the timeline, and opens it in the viewer", async () => {
    const beach = asset({ filename: "playa.jpg", id: "asset_beach" });
    const sunset = asset({ filename: "atardecer.jpg", id: "asset_sunset", taken_local: "2026-05-02T19:00:00.000000" });
    const api = photosApiMock({
      getPhoto: vi.fn(async (id: string) => (id === "asset_beach" ? beach : sunset)),
      getTimeline: twoPhotoTimeline(),
      searchPhotos: vi.fn().mockResolvedValue({
        items: [
          { asset_id: "asset_sunset", id: "hit_sunset", title: "atardecer.jpg", type: "photo" },
          { asset_id: "asset_beach", id: "hit_beach", title: "playa.jpg", type: "photo" },
        ],
        next_cursor: null,
      }),
    });
    const onClearSearch = vi.fn();

    render(<PhotosPage api={api} onClearSearch={onClearSearch} query=" playa " />);

    const results = await screen.findByRole("region", { name: "Resultados de búsqueda en fotos" });
    expect(within(results).getByRole("heading", { name: "Resultados de «playa»" })).toBeInTheDocument();
    expect(await within(results).findByText("2 fotos")).toBeInTheDocument();
    expect(api.searchPhotos).toHaveBeenCalledWith("playa", { limit: 100 });
    // The same grid as the timeline: tiles under their day, newest first; the timeline's other photo is not shown.
    const cells = screen.getAllByRole("gridcell").map((cell) => cell.getAttribute("aria-label"));
    expect(cells).toEqual(["playa.jpg", "atardecer.jpg"]);
    expect(screen.queryByRole("gridcell", { name: "cena.jpg" })).not.toBeInTheDocument();
    expect(screen.queryByRole("group", { name: "Filtrar fotos" })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("gridcell", { name: "playa.jpg" }));
    expect(await screen.findByRole("dialog", { name: "playa.jpg" })).toBeInTheDocument();
    fireEvent.keyDown(document, { key: "Escape" });

    fireEvent.click(within(results).getByRole("button", { name: "Limpiar búsqueda" }));
    expect(onClearSearch).toHaveBeenCalledOnce();
  });

  it("says so when no photo matches, and offers the search over everything", async () => {
    const onSearchEverywhere = vi.fn();
    render(
      <PhotosPage
        api={photosApiMock({ getTimeline: twoPhotoTimeline() })}
        onSearchEverywhere={onSearchEverywhere}
        query="factura"
      />,
    );

    expect(await screen.findByRole("heading", { name: "Sin resultados en fotos" })).toBeInTheDocument();
    expect(screen.queryByRole("gridcell")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Buscar en todo Bento" }));
    expect(onSearchEverywhere).toHaveBeenCalledOnce();
  });

  it("requests 256px thumbnails with etag and skips img when thumbnail_etag is null", () => {
    const { container } = render(
      <PhotoTimeline
        months={[{ count: 2, first_cursor: "cursor_june", month: "2026-06" }]}
        onOpen={vi.fn()}
        onSelectDay={vi.fn()}
        onTrash={vi.fn()}
        resetKey="all"
        selection={gridSelection()}
        timeline={timelineQuery([
          {
            assets: [
              asset({
                id: "asset_ready",
                filename: "ready.jpg",
                thumbnail_etag: "abc123",
                thumbnail_url: "/api/assets/asset_ready/thumbnail",
              }),
              asset({
                id: "asset_pending",
                filename: "pending.jpg",
                thumbnail_etag: null,
                thumbnail_url: "/api/assets/asset_pending/thumbnail",
              }),
            ],
            date: "2026-06-20",
          },
        ])}
      />,
    );

    const imgs = container.querySelectorAll("img");
    expect(imgs).toHaveLength(1);
    expect(imgs[0].getAttribute("src")).toContain("size=256");
    expect(imgs[0].getAttribute("src")).toContain("etag=abc123");
    expect(screen.getByRole("gridcell", { name: "pending.jpg" })).toBeInTheDocument();
  });
});

function LightboxHarness() {
  const [open, setOpen] = useState(false);

  return (
    <div>
      <button onClick={() => setOpen(true)} type="button">
        Abrir
      </button>
      {open ? <PhotoLightbox asset={asset()} onClose={() => setOpen(false)} onToggleFavorite={vi.fn()} /> : null}
    </div>
  );
}

function twoPhotoTimeline() {
  return vi.fn().mockResolvedValue({
    groups: [{ assets: [asset(), asset({ filename: "cena.jpg", id: "asset_2" })], date: "2026-06-20" }],
    next_cursor: null,
  });
}

async function selectWithCtrl(...names: string[]) {
  for (const name of names) {
    fireEvent.click(await screen.findByRole("gridcell", { name }), { ctrlKey: true });
  }
}

function gridSelection(state: SelectionState = emptySelection) {
  return {
    clear: vi.fn(),
    click: vi.fn(() => false),
    range: vi.fn(),
    selectAll: vi.fn(),
    state,
    toggle: vi.fn(),
  };
}

function selectionOf(ids: string[]): SelectionState {
  return { all: null, anchor: ids[0] ?? null, ids: new Set(ids) };
}

function timelineQuery(days: PhotoTimelineGroup[]): TimelineQuery {
  return {
    days,
    error: null,
    fetchNext: vi.fn(),
    fetchingNext: false,
    hasMore: false,
    jumpTo: vi.fn(),
    patchAsset: vi.fn(),
    refresh: vi.fn(async () => undefined),
    reloading: false,
    removeAssets: vi.fn(),
    startCursor: null,
    status: "ready",
  };
}

function albumsApiMock(overrides: Partial<AlbumsApi>): AlbumsApi {
  return {
    addAlbumItem: vi.fn().mockResolvedValue(album()),
    createAlbum: vi.fn().mockResolvedValue(album()),
    deleteAlbum: vi.fn().mockResolvedValue(undefined),
    getAlbum: vi.fn().mockResolvedValue(album()),
    listAlbums: vi.fn().mockResolvedValue({ albums: [], next_cursor: null }),
    removeAlbumItem: vi.fn().mockResolvedValue(album()),
    renameAlbum: vi.fn().mockResolvedValue(album()),
    ...overrides,
  };
}

function album(overrides: Partial<Album> = {}): Album {
  return {
    asset_ids: ["asset_1"],
    cover_asset: null,
    created_at: "2026-06-20T10:00:00.000Z",
    id: "album_1",
    title: "Viaje",
    updated_at: "2026-06-20T10:00:00.000Z",
    ...overrides,
  };
}
