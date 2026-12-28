import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { PhotoAsset, PhotoTimelineGroup } from "../../api/photos";
import { PhotoLightbox } from "../../features/photos/PhotoLightbox";
import { controlsIdleMs, Slideshow } from "../../features/photos/slideshow/Slideshow";
import type { SlideshowSource } from "../../features/photos/slideshow/slideshowSource";
import { loadSlideshow, slideshowPhotos, slideshowStart } from "../../features/photos/slideshow/slideshowSource";
import { slideUrl } from "../../features/photos/slideshow/useSlideshow";
import { MemoriesCard } from "../../features/photos/timeline/MemoriesCard";
import { makePhotoAsset, makePhotosApi } from "./fixtures";

function photo(id: string, overrides: Partial<PhotoAsset> = {}): PhotoAsset {
  return makePhotoAsset({ filename: `${id}.jpg`, id, preview_url: `/assets/${id}/preview`, ...overrides });
}

const photos = [photo("a"), photo("b"), photo("c")];
const instant = () => Promise.resolve();

function renderSlideshow(source: SlideshowSource, onClose = vi.fn(), api = makePhotosApi()) {
  render(<Slideshow api={api} loadImage={instant} onClose={onClose} source={source} />);
  return { api, onClose };
}

function page(groups: PhotoTimelineGroup[], next_cursor: string | null = null) {
  return { groups, next_cursor };
}

describe("slideshow sources", () => {
  it("leaves videos out and starts after a video it was opened on", () => {
    const list = [photo("a"), photo("v", { kind: "video" }), photo("b")];
    expect(slideshowPhotos(list).map((asset) => asset.id)).toEqual(["a", "b"]);
    expect(slideshowStart(list, "v")).toBe("b");
    expect(slideshowStart(list, "a")).toBe("a");
    expect(slideshowStart(list, "missing")).toBeNull();
  });

  it("pages through a whole timeline view", async () => {
    const getTimeline = vi
      .fn()
      .mockResolvedValueOnce(page([{ assets: [photo("a"), photo("v", { kind: "video" })], date: "2026-06-02" }], "c1"))
      .mockResolvedValueOnce(page([{ assets: [photo("b")], date: "2026-06-01" }]));
    const loaded = await loadSlideshow({ getTimeline }, { filter: "album:al_1", kind: "timeline" });
    expect(loaded.assets.map((asset) => asset.id)).toEqual(["a", "b"]);
    expect(getTimeline).toHaveBeenNthCalledWith(1, { cursor: null, filter: "album:al_1", limit: 200 });
    expect(getTimeline).toHaveBeenNthCalledWith(2, { cursor: "c1", filter: "album:al_1", limit: 200 });
  });

  it("plays a memory's day only, from its cursor", async () => {
    const getTimeline = vi.fn().mockResolvedValueOnce(
      page(
        [
          { assets: [photo("a"), photo("b")], date: "2023-12-28" },
          { assets: [photo("x")], date: "2023-12-27" },
        ],
        "more",
      ),
    );
    const loaded = await loadSlideshow(
      { getTimeline },
      { kind: "memory", memory: { count: 2, cover_asset_id: "a", cursor: "mem", day: "2023-12-28", years_ago: 3 } },
    );
    expect(loaded.assets.map((asset) => asset.id)).toEqual(["a", "b"]);
    expect(getTimeline).toHaveBeenCalledTimes(1);
    expect(getTimeline).toHaveBeenCalledWith({ cursor: "mem", filter: "all", limit: 200 });
  });

  it("shows previews, never originals", () => {
    expect(slideUrl(photo("a"))).toMatch(/\/assets\/a\/preview$/);
  });
});

describe("Slideshow", () => {
  afterEach(() => vi.useRealTimers());

  it("plays full screen as a labelled dialog starting at the chosen photo", async () => {
    renderSlideshow({ assets: photos, kind: "assets", startId: "b" });
    const dialog = screen.getByRole("dialog", { name: "Presentación de fotos" });
    expect(await within(dialog).findByRole("img", { name: "b.jpg" })).toBeInTheDocument();
    expect(within(dialog).getByText("2 de 3")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Pausar" })).toBeInTheDocument();
  });

  it("moves with the arrow keys and plays or pauses with Space", async () => {
    renderSlideshow({ assets: photos, kind: "assets" });
    await screen.findByRole("img", { name: "a.jpg" });

    fireEvent.keyDown(document, { key: "ArrowRight" });
    expect(await screen.findByRole("img", { name: "b.jpg" })).toBeInTheDocument();
    expect(screen.getByText("2 de 3")).toBeInTheDocument();

    fireEvent.keyDown(document, { key: "ArrowLeft" });
    fireEvent.keyDown(document, { key: "ArrowLeft" });
    expect(await screen.findByText("3 de 3")).toBeInTheDocument();

    fireEvent.keyDown(document, { key: " " });
    expect(screen.getByRole("button", { name: "Reproducir" })).toBeInTheDocument();
    fireEvent.keyDown(document, { key: " " });
    expect(screen.getByRole("button", { name: "Pausar" })).toBeInTheDocument();
  });

  it("lets Space press a focused control instead of toggling playback", async () => {
    renderSlideshow({ assets: photos, kind: "assets" });
    await screen.findByRole("img", { name: "a.jpg" });
    const shuffle = screen.getByRole("button", { name: "Orden aleatorio" });
    shuffle.focus();
    fireEvent.keyDown(shuffle, { key: " " });
    expect(screen.getByRole("button", { name: "Pausar" })).toBeInTheDocument();
  });

  it("exits with Escape and hands back the photo last on screen", async () => {
    const { onClose } = renderSlideshow({ assets: photos, kind: "assets" });
    await screen.findByRole("img", { name: "a.jpg" });
    fireEvent.keyDown(document, { key: "ArrowRight" });
    await screen.findByRole("img", { name: "b.jpg" });
    fireEvent.keyDown(document, { key: "Escape" });
    expect(onClose).toHaveBeenCalledWith(expect.objectContaining({ id: "b" }));
  });

  it("exits from the close button", async () => {
    const { onClose } = renderSlideshow({ assets: photos, kind: "assets" });
    await screen.findByRole("img", { name: "a.jpg" });
    fireEvent.click(screen.getByRole("button", { name: "Salir de la presentación" }));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("chooses the time per photo and toggles shuffle", async () => {
    renderSlideshow({ assets: photos, kind: "assets" });
    await screen.findByRole("img", { name: "a.jpg" });
    const group = screen.getByRole("group", { name: "Tiempo por foto" });
    expect(within(group).getByRole("button", { name: "5 segundos por foto" })).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(within(group).getByRole("button", { name: "10 segundos por foto" }));
    expect(within(group).getByRole("button", { name: "10 segundos por foto" })).toHaveAttribute("aria-pressed", "true");
    const shuffle = screen.getByRole("button", { name: "Orden aleatorio" });
    fireEvent.click(shuffle);
    expect(shuffle).toHaveAttribute("aria-pressed", "true");
  });

  it("hides the controls after a short idle time while playing and shows them again on mouse move", async () => {
    vi.useFakeTimers();
    renderSlideshow({ assets: photos, kind: "assets" });
    await act(async () => undefined);
    const controls = document.querySelector("[data-slideshow-controls]") as HTMLElement;
    expect(controls).not.toHaveClass("opacity-0");

    act(() => {
      vi.advanceTimersByTime(controlsIdleMs);
    });
    expect(controls).toHaveClass("opacity-0");

    fireEvent.pointerMove(screen.getByRole("img", { name: "a.jpg" }));
    expect(controls).not.toHaveClass("opacity-0");
  });

  it("advances on its own at the chosen interval", async () => {
    vi.useFakeTimers();
    renderSlideshow({ assets: photos, kind: "assets" });
    await act(async () => undefined);
    expect(screen.getByRole("img", { name: "a.jpg" })).toBeInTheDocument();
    await act(async () => {
      vi.advanceTimersByTime(5000);
    });
    expect(screen.getByRole("img", { name: "b.jpg" })).toBeInTheDocument();
  });

  it("asks for fullscreen and ends when fullscreen is left from outside", async () => {
    const request = vi.fn(function (this: HTMLElement) {
      Object.defineProperty(document, "fullscreenElement", { configurable: true, value: this });
      document.dispatchEvent(new Event("fullscreenchange"));
      return Promise.resolve();
    });
    const original = HTMLElement.prototype.requestFullscreen;
    HTMLElement.prototype.requestFullscreen = request;
    try {
      const { onClose } = renderSlideshow({ assets: photos, kind: "assets" });
      expect(request).toHaveBeenCalledTimes(1);
      await screen.findByRole("img", { name: "a.jpg" });
      Object.defineProperty(document, "fullscreenElement", { configurable: true, value: null });
      act(() => {
        document.dispatchEvent(new Event("fullscreenchange"));
      });
      expect(onClose).toHaveBeenCalledTimes(1);
    } finally {
      HTMLElement.prototype.requestFullscreen = original;
      Object.defineProperty(document, "fullscreenElement", { configurable: true, value: null });
    }
  });

  it("loads a whole album before playing and says when there is nothing to show", async () => {
    const api = makePhotosApi({ getTimeline: vi.fn().mockResolvedValue(page([])) });
    renderSlideshow({ filter: "favorites", kind: "timeline" }, vi.fn(), api);
    expect(screen.getByText("Preparando la presentación…")).toBeInTheDocument();
    expect(await screen.findByText("No hay fotos para mostrar.")).toBeInTheDocument();
  });

  it("says when every photo failed to load", async () => {
    render(
      <Slideshow
        api={makePhotosApi()}
        loadImage={() => Promise.reject(new Error("broken"))}
        onClose={vi.fn()}
        source={{ assets: photos, kind: "assets" }}
      />,
    );
    expect(await screen.findByText("No hay fotos para mostrar.")).toBeInTheDocument();
  });
});

describe("slideshow entry points", () => {
  it("starts from the open viewer at the current photo", () => {
    const onSlideshow = vi.fn();
    const shown = photo("a");
    render(<PhotoLightbox asset={shown} onClose={vi.fn()} onSlideshow={onSlideshow} onToggleFavorite={vi.fn()} />);
    fireEvent.click(screen.getByRole("button", { name: "Presentación desde esta foto" }));
    expect(onSlideshow).toHaveBeenCalledWith(shown);
  });

  it("plays a memory from its card", () => {
    const onPlay = vi.fn();
    const memory = { count: 4, cover_asset_id: "a", cursor: "mem", day: "2023-12-28", years_ago: 3 };
    render(<MemoriesCard items={[memory]} onOpen={vi.fn()} onPlay={onPlay} today="2026-12-28" />);
    fireEvent.click(screen.getByRole("button", { name: "Ver como presentación" }));
    expect(onPlay).toHaveBeenCalledWith(memory);
  });
});

describe("slideshow from pages", () => {
  it("is offered in Favoritos and plays the whole view", async () => {
    const { FavoritesPage } = await import("../../features/favorites/FavoritesPage");
    const getTimeline = vi.fn().mockResolvedValue(page([{ assets: [photo("a")], date: "2026-06-20" }]));
    render(<FavoritesPage api={makePhotosApi({ getTimeline })} />);
    fireEvent.click(await screen.findByRole("button", { name: "Presentación" }));
    expect(await screen.findByRole("dialog", { name: "Presentación de fotos" })).toBeInTheDocument();
    await waitFor(() => expect(getTimeline).toHaveBeenCalledWith({ cursor: null, filter: "favorites", limit: 200 }));
  });

  it("starts from the viewer over the timeline it pages through, and Escape leaves it", async () => {
    const { PhotosPage } = await import("../../features/photos/PhotosPage");
    const getTimeline = vi.fn().mockResolvedValue(page([{ assets: [photo("a"), photo("b")], date: "2026-06-20" }]));
    render(<PhotosPage api={makePhotosApi({ getTimeline })} />);
    fireEvent.click(await screen.findByRole("gridcell", { name: "b.jpg" }));
    fireEvent.click(await screen.findByRole("button", { name: "Presentación desde esta foto" }));
    const show = await screen.findByRole("dialog", { name: "Presentación de fotos" });
    expect(screen.queryByRole("dialog", { name: "b.jpg" })).not.toBeInTheDocument();
    expect(within(show).getByText("2 de 2")).toBeInTheDocument();
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Presentación de fotos" })).not.toBeInTheDocument(),
    );
  });
});
