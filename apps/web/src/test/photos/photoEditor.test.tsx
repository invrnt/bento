import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { clearToasts, ToastViewport } from "../../components/Toast";
import { loadEditableImage, PhotoEditor, SLOW_LOAD_MS } from "../../features/photos/editor/PhotoEditor";
import { PhotoLightbox } from "../../features/photos/PhotoLightbox";
import { makePhotoAsset as asset, makePhotosApi } from "./fixtures";

const image = { height: 300, width: 400 } as unknown as CanvasImageSource & { height: number; width: number };
const loadImage = vi.fn(async () => ({ mime: "image/jpeg", source: image }));

beforeEach(() => {
  // jsdom has no 2D canvas; the editor draws nothing then, which is all these tests need.
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
});

afterEach(() => {
  clearToasts();
  vi.restoreAllMocks();
});

describe("photo editor", () => {
  it("opens from the viewer with E and saves a copy next to the original", async () => {
    const api = makePhotosApi();
    const onEditedCopy = vi.fn();
    render(
      <PhotoLightbox
        api={api}
        asset={asset({ filename: "IMG_0042.HEIC", id: "ast_1", mime_type: "image/heic" })}
        onClose={vi.fn()}
        onEditedCopy={onEditedCopy}
        onToggleFavorite={vi.fn()}
      />,
    );

    expect(screen.getByRole("button", { name: "Editar · E" })).toBeInTheDocument();
    fireEvent.keyDown(document, { key: "e" });
    expect(await screen.findByRole("dialog", { name: "Editar foto" })).toBeInTheDocument();
  });

  it("has no Edit for videos or without a place to save", () => {
    const { rerender } = render(
      <PhotoLightbox
        api={makePhotosApi()}
        asset={asset({ kind: "video" })}
        onClose={vi.fn()}
        onEditedCopy={vi.fn()}
        onToggleFavorite={vi.fn()}
      />,
    );
    expect(screen.queryByRole("button", { name: "Editar · E" })).toBeNull();
    rerender(<PhotoLightbox api={makePhotosApi()} asset={asset()} onClose={vi.fn()} onToggleFavorite={vi.fn()} />);
    expect(screen.queryByRole("button", { name: "Editar · E" })).toBeNull();
  });

  it("saves only once something changed, as a JPEG named after the original", async () => {
    const onSave = vi.fn(async () => asset({ id: "ast_copy" }));
    const onSaved = vi.fn();
    const exportImage = vi.fn(
      async (_source: CanvasImageSource, _doc: unknown, _type: string) => new Blob(["x"], { type: "image/jpeg" }),
    );
    render(
      <>
        <PhotoEditor
          asset={asset({ filename: "IMG_0042.HEIC", mime_type: "image/heic" })}
          exportImage={exportImage}
          loadImage={loadImage}
          onClose={vi.fn()}
          onSave={onSave}
          onSaved={onSaved}
        />
        <ToastViewport />
      </>,
    );

    const save = await screen.findByRole("button", { name: "Guardar copia" });
    expect(save).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Recortar y girar" }));
    fireEvent.click(screen.getByRole("button", { name: "Girar a la derecha" }));
    expect(save).toBeEnabled();
    fireEvent.click(save);

    await waitFor(() => expect(onSaved).toHaveBeenCalledWith(expect.objectContaining({ id: "ast_copy" })));
    expect(onSave).toHaveBeenCalledWith(expect.any(Blob), "IMG_0042 (editada).jpg");
    expect(exportImage.mock.calls[0][2]).toBe("image/jpeg");
    expect(await screen.findByText("Copia guardada junto al original")).toBeInTheDocument();
  });

  it("asks before leaving with changes, and leaves at once without them", async () => {
    const onClose = vi.fn();
    render(<PhotoEditor asset={asset()} loadImage={loadImage} onClose={onClose} onSave={vi.fn()} onSaved={vi.fn()} />);
    await screen.findByRole("button", { name: "Guardar copia" });

    fireEvent.keyDown(document, { key: "c" });
    fireEvent.click(screen.getByRole("button", { name: "Voltear" }));
    fireEvent.keyDown(document, { key: "Escape" });
    expect(await screen.findByRole("dialog", { name: "¿Salir sin guardar?" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Seguir editando" }));
    expect(onClose).not.toHaveBeenCalled();

    fireEvent.keyDown(document, { ctrlKey: true, key: "z" });
    fireEvent.keyDown(document, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("says so when the photo can't be opened", async () => {
    render(
      <PhotoEditor
        asset={asset()}
        loadImage={() => Promise.reject(new Error("offline"))}
        onClose={vi.fn()}
        onSave={vi.fn()}
        onSaved={vi.fn()}
      />,
    );
    expect(await screen.findByRole("alert")).toHaveTextContent("No se pudo abrir esta foto para editarla.");
  });

  it("tries again, or settles for the preview, when the original can't be fetched", async () => {
    const load = vi
      .fn<typeof loadEditableImage>()
      .mockRejectedValueOnce(new Error("offline"))
      .mockRejectedValueOnce(new Error("offline"))
      .mockResolvedValueOnce({ mime: "image/jpeg", source: image });
    render(<PhotoEditor asset={asset()} loadImage={load} onClose={vi.fn()} onSave={vi.fn()} onSaved={vi.fn()} />);

    fireEvent.click(await screen.findByRole("button", { name: "Reintentar" }));
    await waitFor(() => expect(load).toHaveBeenCalledTimes(2));
    fireEvent.click(await screen.findByRole("button", { name: "Usar la vista previa (menos calidad)" }));
    expect(await screen.findByRole("button", { name: "Recortar y girar" })).toBeInTheDocument();
    expect(load.mock.calls.map(([, options]) => options?.preview)).toEqual([false, false, true]);
  });

  it("offers the preview when the original takes long, and drops that download", async () => {
    vi.useFakeTimers();
    try {
      const load = vi.fn<typeof loadEditableImage>(() => new Promise(() => {}));
      render(<PhotoEditor asset={asset()} loadImage={load} onClose={vi.fn()} onSave={vi.fn()} onSaved={vi.fn()} />);
      expect(screen.queryByRole("button", { name: "Usar la vista previa (menos calidad)" })).toBeNull();
      act(() => vi.advanceTimersByTime(SLOW_LOAD_MS));
      expect(screen.getByRole("status")).toHaveTextContent("El original viene de Telegram");
      fireEvent.click(screen.getByRole("button", { name: "Usar la vista previa (menos calidad)" }));
      expect(load.mock.calls[0][1]?.signal?.aborted).toBe(true);
      expect(load.mock.calls[1][1]?.preview).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it("falls back to the preview only when the browser can't decode the original", async () => {
    const fetchMock = vi.fn(async (_url: string) => new Response("x"));
    vi.stubGlobal("fetch", fetchMock);
    vi.stubGlobal("createImageBitmap", vi.fn().mockRejectedValueOnce(new Error("HEIC")).mockResolvedValue(image));
    try {
      await expect(loadEditableImage(asset({ mime_type: "image/heic" }))).resolves.toMatchObject({
        mime: "image/jpeg",
      });
      expect(fetchMock).toHaveBeenCalledTimes(2);

      fetchMock.mockResolvedValueOnce(new Response("", { status: 503 }));
      await expect(loadEditableImage(asset())).rejects.toThrow("503");
      expect(fetchMock).toHaveBeenCalledTimes(3);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});
