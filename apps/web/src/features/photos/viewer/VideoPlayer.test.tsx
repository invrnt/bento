import { act, fireEvent, render, screen } from "@testing-library/react";
import type { MockInstance } from "vitest";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { VideoPlayer, type VideoPlayerProps } from "./VideoPlayer";
import { audioStorageKey } from "./videoPlayerModel";

let play: MockInstance<HTMLMediaElement["play"]>;
let pause: MockInstance<HTMLMediaElement["pause"]>;
let load: MockInstance<HTMLMediaElement["load"]>;

function renderPlayer(props: Partial<VideoPlayerProps> = {}) {
  const view = render(
    <VideoPlayer durationMs={20_000} height={180} label="clip.mp4" src="/assets/a1/content" width={480} {...props} />,
  );
  const video = screen.getByLabelText("clip.mp4") as HTMLVideoElement;
  return { ...view, video };
}

function setMedia(video: HTMLVideoElement, values: Partial<Record<"duration" | "paused" | "readyState", unknown>>) {
  for (const [key, value] of Object.entries(values)) {
    Object.defineProperty(video, key, { configurable: true, value });
  }
}

describe("VideoPlayer", () => {
  beforeEach(() => {
    localStorage.clear();
    play = vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);
    pause = vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => undefined);
    load = vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => undefined);
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("fills exactly the given box with a control-less video", () => {
    const { container, video } = renderPlayer({ height: 270, width: 360 });

    const root = container.querySelector<HTMLElement>("[data-video-player]");
    expect(root).not.toBeNull();
    expect(root).toHaveStyle({ height: "270px", width: "360px" });
    expect(root).toContainElement(video);
    expect(video).not.toHaveAttribute("controls");
    expect(video).toHaveAttribute("preload", "metadata");
    expect(video).toHaveAttribute("src", "/assets/a1/content");
    expect(screen.getByText("0:00 / 0:20")).toBeInTheDocument();
    expect(screen.getByRole("slider", { name: "Posición del video" })).toHaveAttribute("aria-valuetext", "0:00 / 0:20");
  });

  it("plays from the big play button", () => {
    renderPlayer();

    const [bigPlay] = screen.getAllByRole("button", { name: "Reproducir" });
    fireEvent.click(bigPlay);

    expect(play).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Pausar" })).toBeInTheDocument();
    expect(screen.queryAllByRole("button", { name: "Reproducir" })).toHaveLength(0);
  });

  it("stays paused when the browser refuses autoplay", async () => {
    play.mockRejectedValue(new DOMException("blocked", "NotAllowedError"));
    renderPlayer({ autoPlay: true });

    expect(play).toHaveBeenCalledTimes(1);
    await act(async () => {});
    expect(screen.getAllByRole("button", { name: "Reproducir" })).toHaveLength(2);
  });

  it("toggles playback with Space on the document when shortcuts are global", () => {
    const { video } = renderPlayer({ globalShortcuts: true });

    expect(fireEvent.keyDown(document.body, { key: " " })).toBe(false);
    expect(play).toHaveBeenCalledTimes(1);

    setMedia(video, { paused: false });
    fireEvent.keyDown(document.body, { key: "k" });
    expect(pause).toHaveBeenCalledTimes(1);
  });

  it("leaves the host's keys, typing and modified keys alone", () => {
    render(
      <>
        <input aria-label="Nombre" />
        <VideoPlayer globalShortcuts height={180} label="clip.mp4" src="/v.mp4" width={480} />
      </>,
    );

    expect(fireEvent.keyDown(document.body, { key: "ArrowRight" })).toBe(true);
    expect(fireEvent.keyDown(document.body, { key: "Escape" })).toBe(true);
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Nombre" }), { key: "k" });
    fireEvent.keyDown(document.body, { ctrlKey: true, key: "k" });

    expect(play).not.toHaveBeenCalled();
  });

  it("only listens inside the player without global shortcuts", () => {
    const { container } = renderPlayer();

    fireEvent.keyDown(document.body, { key: " " });
    expect(play).not.toHaveBeenCalled();

    const root = container.querySelector<HTMLElement>("[data-video-player]");
    if (!root) throw new Error("missing player root");
    fireEvent.keyDown(root, { key: " " });
    expect(play).toHaveBeenCalledTimes(1);
  });

  it("seeks 5 s with J and L", () => {
    const { video } = renderPlayer({ globalShortcuts: true });

    fireEvent.keyDown(document.body, { key: "l" });
    expect(video.currentTime).toBe(5);
    expect(screen.getByText("0:05 / 0:20")).toBeInTheDocument();

    fireEvent.keyDown(document.body, { key: "j" });
    fireEvent.keyDown(document.body, { key: "j" });
    expect(video.currentTime).toBe(0);
  });

  it("mutes with M and remembers the choice", () => {
    const { video } = renderPlayer({ globalShortcuts: true });

    fireEvent.keyDown(document.body, { key: "m" });

    expect(video.muted).toBe(true);
    expect(screen.getByRole("button", { name: "Activar sonido" })).toBeInTheDocument();
    expect(JSON.parse(localStorage.getItem(audioStorageKey) ?? "{}")).toMatchObject({ muted: true });
  });

  it("shows an error overlay with retry and download", () => {
    const { video } = renderPlayer({ downloadUrl: "/assets/a1/download" });

    fireEvent.error(video);

    expect(screen.getByRole("alert")).toHaveTextContent("No se pudo reproducir el video");
    expect(screen.getByRole("link", { name: "Descargar original" })).toHaveAttribute("href", "/assets/a1/download");

    fireEvent.click(screen.getByRole("button", { name: "Reintentar" }));
    expect(load).toHaveBeenCalledTimes(1);
    expect(play).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("switches once to the fallback when the source fails, keeping the position and playing on", () => {
    const { video } = renderPlayer({
      autoPlay: true,
      downloadUrl: "/assets/a1/download",
      fallbackSrc: "/assets/a1/content",
      src: "/assets/a1/playback",
    });
    expect(video).toHaveAttribute("src", "/assets/a1/playback");
    expect(play).toHaveBeenCalledTimes(1);
    video.currentTime = 7;

    fireEvent.error(video);

    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(video).toHaveAttribute("src", "/assets/a1/content");
    expect(play).toHaveBeenCalledTimes(2);
    video.currentTime = 0;
    fireEvent.loadedMetadata(video);
    expect(video.currentTime).toBe(7);

    // The fallback failing too shows the error as usual.
    fireEvent.error(video);
    expect(screen.getByRole("alert")).toHaveTextContent("No se pudo reproducir el video");
    expect(video).toHaveAttribute("src", "/assets/a1/content");
  });

  it("does not resume a paused video after switching to the fallback", () => {
    const { video } = renderPlayer({ fallbackSrc: "/assets/a1/content", src: "/assets/a1/playback" });

    fireEvent.error(video);

    expect(video).toHaveAttribute("src", "/assets/a1/content");
    expect(play).not.toHaveBeenCalled();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("shows buffering progress after a short delay while waiting", () => {
    vi.useFakeTimers();
    const { video } = renderPlayer();
    setMedia(video, { duration: 20 });
    Object.defineProperty(video, "buffered", {
      configurable: true,
      value: { end: () => 5, length: 1, start: () => 0 },
    });

    fireEvent.click(screen.getAllByRole("button", { name: "Reproducir" })[0]);
    fireEvent.waiting(video);
    act(() => vi.advanceTimersByTime(299));
    expect(screen.getByRole("status")).not.toHaveTextContent("Cargando video…");

    act(() => vi.advanceTimersByTime(1));
    expect(screen.getByRole("status")).toHaveTextContent("Cargando video…");
    expect(screen.getByRole("status")).toHaveTextContent("25 % cargado");

    setMedia(video, { readyState: 4 });
    fireEvent.playing(video);
    expect(screen.getByRole("status")).not.toHaveTextContent("Cargando video…");
  });

  it("opens the speed menu and applies the chosen rate", () => {
    const { video } = renderPlayer();

    fireEvent.click(screen.getByRole("button", { name: /Velocidad/ }));
    const menu = screen.getByRole("menu", { name: "Velocidad" });
    expect(menu).toBeInTheDocument();
    expect(screen.getByRole("menuitemradio", { name: "Normal" })).toHaveAttribute("aria-checked", "true");

    fireEvent.click(screen.getByRole("menuitemradio", { name: "1,5×" }));

    expect(video.playbackRate).toBe(1.5);
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
  });

  it("pauses when unmounted", () => {
    const { unmount } = renderPlayer();
    unmount();
    expect(pause).toHaveBeenCalled();
  });

  it("zooms the picture with the wheel and keys, and a drag pans without toggling playback", () => {
    const { video } = renderPlayer({ globalShortcuts: true, zoomable: true });
    const surface = video.closest("[data-video-player]") as HTMLElement;

    expect(fireEvent.wheel(surface, { deltaY: -100 })).toBe(false);
    expect(video.style.transform).toMatch(/scale\(1\.16/);
    expect(video.parentElement).toHaveAttribute("data-zoomed");

    fireEvent.pointerDown(surface, { button: 0, clientX: 10, clientY: 10, pointerId: 1 });
    fireEvent.pointerMove(surface, { clientX: 40, clientY: 10, pointerId: 1 });
    fireEvent.pointerUp(surface, { clientX: 40, clientY: 10, pointerId: 1 });
    fireEvent.click(video);
    expect(play).not.toHaveBeenCalled();

    expect(fireEvent.keyDown(document.body, { key: "0" })).toBe(false);
    expect(video.style.transform).toBe("");
    fireEvent.keyDown(document.body, { key: "+" });
    expect(video.style.transform).toMatch(/scale\(1\.5\)/);
  });

  it("does not zoom unless asked", () => {
    const { video } = renderPlayer({ globalShortcuts: true });

    expect(fireEvent.wheel(video.parentElement as HTMLElement, { deltaY: -100 })).toBe(true);
    expect(fireEvent.keyDown(document.body, { key: "+" })).toBe(true);
    expect(video.style.transform).toBe("");
  });
});
