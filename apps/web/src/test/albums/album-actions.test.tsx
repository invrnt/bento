import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Album, AlbumsApi } from "../../api/albums";
import { clearToasts, ToastViewport } from "../../components/Toast";
import { AlbumDetailPage } from "../../features/albums/AlbumDetailPage";
import { AlbumsPage } from "../../features/albums/AlbumsPage";
import { makePhotoAsset, makePhotosApi } from "../photos/fixtures";

describe("Album actions", () => {
  afterEach(() => act(() => clearToasts()));

  it("opens the album menu with the right mouse button", async () => {
    const onOpenAlbum = vi.fn();
    render(<AlbumsPage api={albumsApiMock()} onOpenAlbum={onOpenAlbum} />);

    fireEvent.contextMenu(await screen.findByRole("button", { name: "Abrir álbum Viaje" }));

    expect(await screen.findByRole("menuitem", { name: "Renombrar…" })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Copiar nombre" })).toBeInTheDocument();
    expect(screen.getByRole("menuitem", { name: "Eliminar álbum" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("menuitem", { name: "Abrir" }));

    expect(onOpenAlbum).toHaveBeenCalledWith("album_1");
  });

  it("renames an album from the … button without opening it", async () => {
    const onOpenAlbum = vi.fn();
    const api = albumsApiMock({ renameAlbum: vi.fn().mockResolvedValue(album({ title: "Vacaciones" })) });
    render(
      <>
        <AlbumsPage api={api} onOpenAlbum={onOpenAlbum} />
        <ToastViewport />
      </>,
    );

    fireEvent.click(await screen.findByRole("button", { name: "Acciones del álbum Viaje" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Renombrar…" }));
    expect(onOpenAlbum).not.toHaveBeenCalled();

    const dialog = await screen.findByRole("dialog", { name: "Renombrar álbum" });
    const input = within(dialog).getByLabelText("Nombre del álbum");
    expect(input).toHaveValue("Viaje");
    fireEvent.change(input, { target: { value: "  Vacaciones " } });
    fireEvent.submit(input.closest("form") as HTMLFormElement);

    await waitFor(() => expect(api.renameAlbum).toHaveBeenCalledWith("album_1", "Vacaciones"));
    expect(await screen.findByRole("heading", { name: "Vacaciones" })).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(await screen.findByText("Álbum renombrado a «Vacaciones»")).toBeInTheDocument();
  });

  it("refuses an empty title and shows API errors", async () => {
    const api = albumsApiMock({ renameAlbum: vi.fn().mockRejectedValue(new Error("Título no válido")) });
    render(<AlbumsPage api={api} />);

    fireEvent.contextMenu(await screen.findByRole("button", { name: "Abrir álbum Viaje" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Renombrar…" }));

    const dialog = await screen.findByRole("dialog", { name: "Renombrar álbum" });
    // The closing context menu must not pull focus back to the card.
    await waitFor(() => expect(within(dialog).getByLabelText("Nombre del álbum")).toHaveFocus());
    fireEvent.change(within(dialog).getByLabelText("Nombre del álbum"), { target: { value: "   " } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Guardar" }));

    expect(await within(dialog).findByRole("alert")).toHaveTextContent("Escribe un nombre para el álbum.");
    expect(api.renameAlbum).not.toHaveBeenCalled();

    fireEvent.change(within(dialog).getByLabelText("Nombre del álbum"), { target: { value: "Otro" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Guardar" }));

    expect(await within(dialog).findByRole("alert")).toHaveTextContent("Título no válido");
    expect(api.renameAlbum).toHaveBeenCalledWith("album_1", "Otro");
    expect(screen.getByRole("heading", { name: "Viaje" })).toBeInTheDocument();
  });

  it("deletes an album after confirming and keeps the others", async () => {
    const api = albumsApiMock({
      listAlbums: vi.fn().mockResolvedValue({
        albums: [album(), album({ id: "album_2", title: "Familia" })],
        next_cursor: null,
      }),
    });
    render(<AlbumsPage api={api} />);

    fireEvent.contextMenu(await screen.findByRole("button", { name: "Abrir álbum Viaje" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Eliminar álbum" }));

    const dialog = await screen.findByRole("dialog", { name: "Eliminar álbum" });
    expect(dialog).toHaveTextContent("Las fotos y videos se quedan en tu biblioteca.");
    expect(dialog).toHaveTextContent("todos tus dispositivos");
    expect(api.deleteAlbum).not.toHaveBeenCalled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Eliminar álbum" }));

    await waitFor(() => expect(api.deleteAlbum).toHaveBeenCalledWith("album_1"));
    await waitFor(() => expect(screen.queryByRole("button", { name: "Abrir álbum Viaje" })).not.toBeInTheDocument());
    expect(screen.getByRole("button", { name: "Abrir álbum Familia" })).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("cancelling the delete dialog keeps the album", async () => {
    const api = albumsApiMock();
    render(<AlbumsPage api={api} />);

    fireEvent.contextMenu(await screen.findByRole("button", { name: "Abrir álbum Viaje" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Eliminar álbum" }));
    const dialog = await screen.findByRole("dialog", { name: "Eliminar álbum" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancelar" }));

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(api.deleteAlbum).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Abrir álbum Viaje" })).toBeInTheDocument();
  });

  it("renames and deletes from the album page header", async () => {
    const onBack = vi.fn();
    const api = albumsApiMock({ renameAlbum: vi.fn().mockResolvedValue(album({ title: "Vacaciones" })) });
    const photos = makePhotosApi({
      getTimeline: vi
        .fn()
        .mockResolvedValue({ groups: [{ assets: [makePhotoAsset()], date: "2026-06-20" }], next_cursor: null }),
    });
    render(<AlbumDetailPage albumId="album_1" api={api} onBack={onBack} photosApi={photos} />);

    const header = (await screen.findByRole("heading", { name: "Viaje" })).closest("header") as HTMLElement;
    fireEvent.click(within(header).getByRole("button", { name: "Acciones del álbum Viaje" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Renombrar…" }));
    const renameDialog = await screen.findByRole("dialog", { name: "Renombrar álbum" });
    fireEvent.change(within(renameDialog).getByLabelText("Nombre del álbum"), { target: { value: "Vacaciones" } });
    fireEvent.click(within(renameDialog).getByRole("button", { name: "Guardar" }));

    expect(await screen.findByRole("heading", { name: "Vacaciones" })).toBeInTheDocument();
    expect(within(header).getByText("1 elemento")).toBeInTheDocument();

    fireEvent.click(within(header).getByRole("button", { name: "Acciones del álbum Vacaciones" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Eliminar álbum" }));
    const deleteDialog = await screen.findByRole("dialog", { name: "Eliminar álbum" });
    fireEvent.click(within(deleteDialog).getByRole("button", { name: "Eliminar álbum" }));

    await waitFor(() => expect(api.deleteAlbum).toHaveBeenCalledWith("album_1"));
    await waitFor(() => expect(onBack).toHaveBeenCalledTimes(1));
  });
});

function albumsApiMock(overrides: Partial<AlbumsApi> = {}): AlbumsApi {
  return {
    addAlbumItem: vi.fn().mockResolvedValue(album()),
    createAlbum: vi.fn().mockResolvedValue(album()),
    deleteAlbum: vi.fn().mockResolvedValue(undefined),
    getAlbum: vi.fn().mockResolvedValue(album()),
    listAlbums: vi.fn().mockResolvedValue({ albums: [album()], next_cursor: null }),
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
