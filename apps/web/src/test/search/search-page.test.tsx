import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { apiClient } from "../../api/client";
import type { DriveApi, DriveSearchItem } from "../../api/drive";
import { DriveBrowser } from "../../features/drive/DriveBrowser";
import { searchContextFor, searchHref, shownSearchQuery } from "../../routes/routeConfig";
import { SearchRoute, searchQueryFrom } from "../../routes/search";
import { explorerApiFakes } from "../drive/explorerApiFakes";

const query = "introducción a la contabilidad";

function hit(overrides: Partial<DriveSearchItem>): DriveSearchItem {
  return {
    asset_id: null,
    id: "hit",
    processing_state: "indexed",
    reason: "Coincidio por OCR y busqueda semantica y nombre de carpeta",
    score: 0.68,
    subtitle: "Dec 2026",
    thumbnail_url: null,
    title: "",
    type: "asset",
    ...overrides,
  };
}

/** The reported search: files of a folder rank above the folder itself, and one PDF matched twice. */
const results: DriveSearchItem[] = [
  hit({
    asset_id: "asset_tema1",
    folder_id: "folder_course",
    folder_name: "Introducción a la contabilidad",
    id: "asset_tema1",
    match_reasons: ["ocr_text", "folder_name", "semantic"],
    mime_type: "application/pdf",
    size_bytes: 2_097_152,
    title: "tema1.pdf",
    type: "pdf_page",
    updated_at: "2026-12-01T10:00:00+00:00",
  }),
  hit({
    asset_id: "asset_tema1",
    folder_id: "folder_course",
    folder_name: "Introducción a la contabilidad",
    id: "ocr_tema1",
    match_reasons: ["ocr_text"],
    title: "tema1.pdf",
    type: "ocr_block",
  }),
  hit({
    asset_id: "asset_notes",
    folder_id: null,
    id: "asset_notes",
    match_reasons: ["semantic"],
    mime_type: "text/markdown",
    title: "Contabilidad bajo NIIF.md",
    type: "document",
  }),
  hit({ id: "album_course", match_reasons: ["album"], title: "Contabilidad en clase", type: "album" }),
  hit({
    folder_id: "folder_uni",
    folder_name: "Universidad",
    id: "folder_course",
    match_reasons: ["folder_name"],
    score: 0.95,
    title: "Introducción a la contabilidad",
    type: "folder",
    updated_at: "2026-11-20T10:00:00+00:00",
  }),
];

function createApi(items: DriveSearchItem[] = results): DriveApi {
  return {
    createFolder: vi.fn(),
    deleteAsset: vi.fn(),
    deleteFolder: vi.fn(),
    downloadUrl: (assetId) => `/api/assets/${assetId}/download`,
    listItems: vi.fn(async () => ({ breadcrumbs: [], items: [], next_cursor: null })),
    moveAsset: vi.fn(),
    moveFolder: vi.fn(),
    ...explorerApiFakes(),
    previewUrl: (assetId) => `/api/assets/${assetId}/preview`,
    renameAsset: vi.fn(),
    renameFolder: vi.fn(),
    search: vi.fn(async () => ({ facets: [], items, next_cursor: null })),
    thumbnailUrl: (assetId) => `/api/assets/${assetId}/thumbnail`,
    uploadFiles: vi.fn(),
  };
}

function openButtons(): string[] {
  return screen.getAllByRole("button", { name: /^Abrir / }).map((button) => button.getAttribute("aria-label") ?? "");
}

describe("search results page", () => {
  beforeEach(() => {
    window.localStorage.clear();
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => ({ blob: async () => new Blob(["%PDF"]), ok: true, status: 200, text: async () => "" })),
    );
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("lists the folder named like the query first, then each file once, as Drive entries", async () => {
    const api = createApi();
    render(<DriveBrowser api={api} browserTabs globalSearch={query} />);

    expect(screen.getByRole("heading", { level: 1, name: `Resultados de «${query}»` })).toBeInTheDocument();
    await screen.findByRole("button", { name: "Abrir tema1.pdf" });
    expect(openButtons()).toEqual([
      "Abrir Introducción a la contabilidad",
      "Abrir tema1.pdf",
      "Abrir Contabilidad bajo NIIF.md",
    ]);
    expect(api.search).toHaveBeenCalledWith({ folderId: null, query });
    // No folder is open: nothing is listed but the results, and the page has no second search box or path.
    expect(api.listItems).not.toHaveBeenCalled();
    expect(screen.queryByRole("searchbox")).not.toBeInTheDocument();
    expect(screen.queryByRole("navigation", { name: "Carpetas" })).not.toBeInTheDocument();
    expect(within(screen.getByRole("status")).getByText("3 elementos")).toBeInTheDocument();
  });

  it("says where each result is instead of a relevance percentage, badges or the raw reason", async () => {
    render(<DriveBrowser api={createApi()} browserTabs globalSearch={query} />);

    const section = (await screen.findByTestId("drive-entries")).closest("section") as HTMLElement;
    expect(within(section).getByText("En Introducción a la contabilidad · Coincide con su texto")).toBeInTheDocument();
    expect(within(section).getByText("En Drive · Contenido relacionado")).toBeInTheDocument();
    expect(within(section).getByText("En Universidad")).toBeInTheDocument();
    expect(section).not.toHaveTextContent("68");
    expect(section).not.toHaveTextContent("%");
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
    expect(section).not.toHaveTextContent("Indexado");
    expect(section).not.toHaveTextContent("Página PDF");
    expect(section).not.toHaveTextContent("Coincidio por");
  });

  it("opens a found folder in Drive", async () => {
    const onNavigate = vi.fn();
    render(<DriveBrowser api={createApi()} browserTabs globalSearch={query} onNavigate={onNavigate} />);

    fireEvent.click(await screen.findByRole("button", { name: "Abrir Introducción a la contabilidad" }));

    expect(onNavigate).toHaveBeenCalledWith("folder_course", undefined);
  });

  it("opens a found file in Drive's viewer", async () => {
    render(<DriveBrowser api={createApi()} browserTabs globalSearch={query} />);

    fireEvent.click(await screen.findByRole("button", { name: "Abrir tema1.pdf" }));

    expect(await screen.findByRole("dialog", { name: "tema1.pdf" })).toBeInTheDocument();
  });

  it("offers Drive's own menu on right click, with the file's location", async () => {
    const onNavigate = vi.fn();
    render(<DriveBrowser api={createApi()} browserTabs globalSearch={query} onNavigate={onNavigate} />);

    fireEvent.contextMenu(await screen.findByRole("button", { name: "Abrir tema1.pdf" }));
    const menu = await screen.findByRole("menu", { name: "Acciones tema1.pdf" });
    for (const name of ["Vista rápida", "Descargar", "Abrir ubicación del archivo", "Renombrar", "Mover", "Eliminar"]) {
      expect(within(menu).getByRole("menuitem", { name: new RegExp(`^${name}`) })).toBeInTheDocument();
    }

    fireEvent.click(within(menu).getByRole("menuitem", { name: "Abrir ubicación del archivo" }));
    expect(onNavigate).toHaveBeenCalledWith("folder_course", "asset:asset_tema1");
  });

  it("opens the location of a result that sits in the root of Drive", async () => {
    const onNavigate = vi.fn();
    render(<DriveBrowser api={createApi()} browserTabs globalSearch={query} onNavigate={onNavigate} />);

    fireEvent.contextMenu(await screen.findByRole("button", { name: "Abrir Contabilidad bajo NIIF.md" }));
    const menu = await screen.findByRole("menu", { name: "Acciones Contabilidad bajo NIIF.md" });
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Abrir ubicación del archivo" }));

    expect(onNavigate).toHaveBeenCalledWith(null, "asset:asset_notes");
  });

  it("switches between Drive's grid and list, and the list shows size and date", async () => {
    render(<DriveBrowser api={createApi()} browserTabs globalSearch={query} />);
    await screen.findByRole("button", { name: "Abrir tema1.pdf" });
    expect(screen.queryByRole("group", { name: "Columnas de la lista" })).not.toBeInTheDocument();

    fireEvent.click(within(screen.getByRole("radiogroup", { name: "Vista" })).getByRole("radio", { name: "Lista" }));

    const columns = await screen.findByRole("group", { name: "Columnas de la lista" });
    // Results keep their relevance order until a column is chosen.
    expect(within(columns).getByRole("columnheader", { name: "Nombre" })).toHaveAttribute("aria-sort", "none");
    const row = screen.getByRole("button", { name: "Abrir tema1.pdf" }).closest("article") as HTMLElement;
    expect(within(row).getByText("2 MB")).toBeInTheDocument();
    expect(within(row).getByText("PDF")).toBeInTheDocument();
    expect(openButtons()[0]).toBe("Abrir Introducción a la contabilidad");
  });

  it("links the albums it found to Photos", async () => {
    render(<DriveBrowser api={createApi()} browserTabs globalSearch={query} />);

    const albums = await screen.findByRole("navigation", { name: "Álbumes" });
    expect(within(albums).getByRole("link", { name: "Contabilidad en clase" })).toHaveAttribute(
      "href",
      "/albums/album_course",
    );
  });

  it("says nothing was found without offering to go back to a folder", async () => {
    render(<DriveBrowser api={createApi([])} browserTabs globalSearch="zzzz" />);

    expect(await screen.findByRole("heading", { name: "Sin resultados" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Limpiar búsqueda" })).not.toBeInTheDocument();
  });

  it("asks for a query when there is none", () => {
    const api = createApi();
    render(<DriveBrowser api={api} browserTabs globalSearch="  " />);

    expect(screen.getByRole("heading", { level: 1, name: "Búsqueda" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Busca en todo Bento" })).toBeInTheDocument();
    expect(api.search).not.toHaveBeenCalled();
  });

  it("reads the query from the route and takes a found folder to its Drive URL", async () => {
    // The default client captured `fetch` at import, so the typed client is what gets routed.
    const request = vi.spyOn(apiClient, "request").mockImplementation(async (path: string) => {
      const body = path.startsWith("/search")
        ? { facets: [], items: results, next_cursor: null }
        : { pinned: [], recent: [], starred: [] };
      return body as never;
    });
    window.history.pushState({}, "", `/search?q=${encodeURIComponent(query)}`);

    try {
      render(<SearchRoute />);
      fireEvent.click(await screen.findByRole("button", { name: "Abrir Introducción a la contabilidad" }));

      await waitFor(() => expect(window.location.pathname).toBe("/drive/folders/folder_course"));
      expect(request.mock.calls.some(([path]) => path.startsWith("/search?") && path.includes("q=introducci"))).toBe(
        true,
      );
    } finally {
      request.mockRestore();
      window.history.pushState({}, "", "/");
    }
  });
});

describe("where the search box searches", () => {
  it("searches the Photos grid from Photos and everything from any other page", () => {
    expect(searchContextFor("/photos")).toBe("photos");
    expect(searchContextFor("/photos/asset_1")).toBe("everything");
    expect(searchContextFor("/drive/folders/f1")).toBe("everything");
    expect(searchHref("/photos", " playa ")).toBe("/photos?q=playa");
    expect(searchHref("/photos", "  ")).toBe("/photos");
    expect(searchHref("/drive", "factura 2026")).toBe("/search?q=factura%202026");
    expect(searchHref("/search", "")).toBe("/search");
  });

  it("knows the query a page is showing", () => {
    expect(shownSearchQuery("/search", "?q=factura")).toBe("factura");
    expect(shownSearchQuery("/photos", "?q=playa")).toBe("playa");
    expect(shownSearchQuery("/drive", "?q=playa")).toBe("");
    expect(searchQueryFrom("?q=%20hola%20")).toBe("hola");
    expect(searchQueryFrom("")).toBe("");
  });
});
