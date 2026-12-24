import { act, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { apiClient, onApiError } from "../../api/client";
import type { DriveApi } from "../../api/drive";
import { DriveBrowser } from "../../features/drive/DriveBrowser";
import { ImportFromTelegramDialog } from "../../features/import/ImportFromTelegramDialog";
import { PhotoDetailPage } from "../../features/photos/PhotoDetailPage";
import { PhotosPage } from "../../features/photos/PhotosPage";
import { useUploadQueue } from "../../features/photos/timeline/useUploadQueue";
import { AllSpacesChip } from "../../features/spaces/AllSpacesChip";
import { SpaceProvider } from "../../features/spaces/SpaceContext";
import { spaceApis } from "../../features/spaces/spaceApis";
import type { SpacesData } from "../../features/spaces/spaceModel";
import { disabledSpaces } from "../../features/spaces/spaceModel";
import { searchPath } from "../../routes/search";
import { fakeApi, installMemoryStorage } from "../core/testkit";
import { explorerApiFakes } from "../drive/explorerApiFakes";
import { makePhotoAsset, makePhotosApi } from "../photos/fixtures";
import { makeSpacesData } from "./fixtures";

type Sent = { body: unknown; path: string; space: unknown };

/** What the shared clients send, answered with an empty object. */
function recordRequests(): Sent[] {
  const sent: Sent[] = [];
  vi.spyOn(apiClient, "request").mockImplementation(async (path, options) => {
    const space = new URLSearchParams(path.split("?")[1]).get("space") ?? options?.query?.space;
    sent.push({ body: options?.body, path, space });
    return {} as never;
  });
  return sent;
}

function inSpace(spaceId: string, data: SpacesData = makeSpacesData()) {
  return ({ children }: { children: ReactNode }) => (
    <SpaceProvider data={data} spaceId={spaceId}>
      {children}
    </SpaceProvider>
  );
}

beforeEach(() => {
  installMemoryStorage();
});
afterEach(() => vi.restoreAllMocks());

describe("requests of a shared space", () => {
  it("sends `space` on every listing and count", async () => {
    const sent = recordRequests();
    const { albums, drive, photos, search, trash } = spaceApis("spc_fam");
    await photos.getTimeline();
    await photos.getTimelineIndex("favorites");
    await photos.getMemories("2026-12-24");
    await photos.searchPhotos("playa");
    await albums.listAlbums();
    await drive.listItems({ folderId: null });
    await drive.quickAccess();
    await drive.resolvePath("/Viajes");
    await drive.search({ folderId: null, query: "playa" });
    await search.search({ q: "playa" });
    await trash.list({});
    expect(sent).toHaveLength(11);
    for (const { path, space } of sent) expect(space, path).toBe("spc_fam");
  });

  it("sends `space_id` on everything that creates or uploads", async () => {
    const sent = recordRequests();
    const { albums, drive, importFromTelegram, photos } = spaceApis("spc_fam");
    const file = new File(["x"], "a.jpg", { type: "image/jpeg" });
    await albums.createAlbum("Navidad");
    await drive.createFolder({ name: "Viajes", parentId: null });
    await drive.uploadFiles({ files: [file], folderId: null });
    await drive.uploadLocalFile?.({ folderId: null, path: "/a.jpg" });
    await photos.uploadPhoto(file);
    await importFromTelegram({ chat_id: 1, message_ids: [2] } as never);
    expect(sent).toHaveLength(6);
    for (const { body, path } of sent) {
      const spaceId = body instanceof FormData ? body.get("space_id") : (body as { space_id?: string }).space_id;
      expect(spaceId, path).toBe("spc_fam");
    }
  });

  it("asks for all of them only when the search says so", async () => {
    const sent = recordRequests();
    await spaceApis("spc_fam").drive.search({ folderId: null, query: "playa", space: "all" });
    expect(sent[0].path).toBe("/search?limit=100&q=playa&space=all");
    expect(searchPath("a b", true)).toBe("/search?q=a%20b&space=all");
  });

  it("names Mi espacio too, so a folder of another space is refused there", async () => {
    const sent = recordRequests();
    const { drive, photos, trash } = spaceApis("personal");
    await drive.listItems({ folderId: "folder_of_family" });
    await drive.uploadLocalFile?.({ folderId: "folder_of_family", path: "/a.jpg" });
    await photos.getTimeline();
    await trash.list({});
    expect(sent[1].body).toMatchObject({ space_id: "personal" });
    for (const { path, space } of [sent[0], sent[2], sent[3]]) expect(space, path).toBe("personal");
  });

  it("says which space a refusal was about, whichever is on screen", async () => {
    const heard = vi.fn();
    const stop = onApiError(heard);
    const api = fakeApi();
    vi.spyOn(apiClient, "request").mockImplementation((path, options) => api.client.request(path, options));
    await expect(spaceApis("spc_fam").drive.deleteAsset("asset_1")).rejects.toThrow();
    await expect(spaceApis("personal", false).drive.deleteAsset("asset_1")).rejects.toThrow();
    stop();
    expect(heard.mock.calls.map(([, spaceId]) => spaceId)).toEqual(["spc_fam", undefined]);
  });

  it("names no space while they are off", async () => {
    const sent = recordRequests();
    const { drive, search, trash } = spaceApis("personal", false);
    await drive.listItems({ folderId: null });
    await drive.createFolder({ name: "Viajes", parentId: null });
    await search.search({ q: "playa" });
    await trash.list({});
    expect(sent).toHaveLength(4);
    // `undefined` fields are left out, so any space sent would show here.
    expect(JSON.stringify(sent)).not.toContain("space");
  });

  it("keeps the same clients for the same space", () => {
    expect(spaceApis("spc_fam")).toBe(spaceApis("spc_fam"));
    expect(spaceApis("spc_fam")).not.toBe(spaceApis("spc_club"));
  });
});

describe("uploads", () => {
  it("finishes in the space where they started, even after switching", async () => {
    const waiting: Array<() => void> = [];
    const family = makePhotosApi({
      uploadPhoto: vi.fn(() => new Promise((resolve) => waiting.push(() => resolve(makePhotoAsset())))) as never,
    });
    const club = makePhotosApi();
    const { rerender, result } = renderHook(({ api }) => useUploadQueue(api, vi.fn()), {
      initialProps: { api: family },
    });
    const files = ["a", "b", "c"].map((name) => new File([name], `${name}.jpg`, { type: "image/jpeg" }));
    act(() => result.current.add(files));
    expect(family.uploadPhoto).toHaveBeenCalledTimes(2);

    rerender({ api: club });
    await act(async () => waiting[0]());
    await waitFor(() => expect(family.uploadPhoto).toHaveBeenCalledTimes(3));
    expect(club.uploadPhoto).not.toHaveBeenCalled();
  });

  it("says where files will be saved, only to someone who has shared spaces", async () => {
    const page = <PhotosPage api={makePhotosApi()} />;
    const { unmount } = render(page, { wrapper: inSpace("spc_fam") });
    const [upload] = await screen.findAllByRole("button", { name: /Subir/ });
    expect(upload).toHaveAccessibleDescription("Se guardará en Familia");
    const notes = screen.getAllByText("Se guardará en Familia");
    expect(notes.filter((note) => !note.classList.contains("sr-only"))).toHaveLength(1);
    expect(
      screen.getByText("Las fotos y los videos que añadas aquí los verán las personas de Familia."),
    ).toBeInTheDocument();
    unmount();

    render(page, { wrapper: inSpace("personal", disabledSpaces) });
    expect(await screen.findAllByRole("button", { name: /Subir/ })).not.toHaveLength(0);
    expect(screen.queryByText(/Se guardará en/)).not.toBeInTheDocument();
  });
});

describe("importing from Telegram", () => {
  it("says beside the button where it will be saved", async () => {
    const api = {
      listChats: vi.fn(async () => ({ items: [{ id: 1, kind: "saved" as const, title: "Saved Messages" }] })),
      listMedia: vi.fn(async () => ({ items: [], next_cursor: null })),
    };
    render(<ImportFromTelegramDialog api={api} onClose={vi.fn()} open />, { wrapper: inSpace("spc_fam") });
    fireEvent.click(await screen.findByRole("radio", { name: /Mensajes guardados/ }));
    fireEvent.click(screen.getByRole("button", { name: "Continuar" }));
    expect(await screen.findByRole("button", { name: "Importar 1 elemento" })).toHaveAccessibleDescription(
      "Se guardará en Familia",
    );
    expect(screen.getByText("Se guardará en Familia")).toBeVisible();
  });
});

describe("a photo opened under the address of another space", () => {
  const photoOf = (spaceId: string) =>
    makePhotosApi({ getPhoto: vi.fn().mockResolvedValue(makePhotoAsset({ space_id: spaceId })) });

  afterEach(() => window.history.pushState({}, "", "/"));

  it("moves to the address of its space", async () => {
    window.history.pushState({}, "", "/photos/asset_1");
    render(<PhotoDetailPage api={photoOf("spc_fam")} assetId="asset_1" />, { wrapper: inSpace("personal") });
    await waitFor(() => expect(window.location.pathname).toBe("/spaces/spc_fam/photos/asset_1"));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("is not found when that space is not here", async () => {
    window.history.pushState({}, "", "/photos/asset_1");
    render(<PhotoDetailPage api={photoOf("spc_gone")} assetId="asset_1" />, { wrapper: inSpace("personal") });
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(window.location.pathname).toBe("/photos/asset_1");
  });
});

describe("surfaces", () => {
  it("titles the favorites with the space's name", async () => {
    render(<PhotosPage api={makePhotosApi()} fixedFilter="favorites" />, { wrapper: inSpace("spc_fam") });
    expect(await screen.findByRole("heading", { name: "Favoritos de Familia" })).toBeInTheDocument();
  });

  it("searches every space from the chip and labels each result", async () => {
    const api = {
      ...explorerApiFakes(),
      downloadUrl: (id: string) => `/api/assets/${id}/download`,
      listItems: vi.fn(async () => ({ breadcrumbs: [], items: [], next_cursor: null })),
      previewUrl: (id: string) => `/api/assets/${id}/preview`,
      search: vi.fn(async () => ({
        facets: [],
        items: [
          {
            asset_id: null,
            folder_id: "folder_root",
            folder_name: "Casa",
            id: "folder_trips",
            match_reasons: ["folder_name"],
            processing_state: "indexed",
            reason: "",
            score: 1,
            space_id: "spc_fam",
            subtitle: null,
            thumbnail_url: null,
            title: "Viajes",
            type: "folder",
            updated_at: "2026-12-01T10:00:00Z",
          },
        ],
        next_cursor: null,
      })),
      thumbnailUrl: (id: string) => `/api/assets/${id}/thumbnail`,
    } as unknown as DriveApi;
    const onAllSpacesChange = vi.fn();
    const onNavigate = vi.fn();
    render(
      <DriveBrowser
        allSpaces
        api={api}
        globalSearch="viajes"
        onAllSpacesChange={onAllSpacesChange}
        onNavigate={onNavigate}
      />,
      { wrapper: inSpace("personal") },
    );
    await waitFor(() => expect(api.search).toHaveBeenCalledWith({ folderId: null, query: "viajes", space: "all" }));
    expect((await screen.findAllByText(/^Familia · /)).length).toBeGreaterThan(0);

    fireEvent.click(screen.getByRole("button", { name: "Todos mis espacios", pressed: true }));
    expect(onAllSpacesChange).toHaveBeenCalledWith(false);
  });

  it("offers the chip only with shared spaces", () => {
    render(<AllSpacesChip active={false} onChange={vi.fn()} />);
    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });
});
