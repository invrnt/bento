import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { SearchApi, SearchRequest, SearchResponse } from "../../api/search";
import { TopSearch } from "../../components/TopSearch";
import { SearchView } from "../../features/search";

const groupedResponse: SearchResponse = {
  facets: [
    { count: 1, type: "document" },
    { count: 1, type: "photo" },
  ],
  items: [
    {
      asset_id: "asset-photo",
      id: "photo-hit",
      processing_state: "indexed",
      reason: "Coincidio por metadata visual",
      score: 0.4,
      subtitle: "Mar 2026",
      thumbnail_url: "/api/assets/asset-photo/thumbnail",
      title: "IMG_001.jpg",
      type: "photo",
    },
    {
      asset_id: "asset-doc",
      folder_id: "folder-tax",
      folder_name: "Impuestos",
      id: "document-hit",
      match_reasons: ["ocr_text", "document_type"],
      processing_state: "indexed",
      reason: "Coincidio por OCR y tipo de documento",
      score: 0.91,
      subtitle: "Factura / 2026",
      thumbnail_url: "/api/assets/asset-doc/thumbnail",
      title: "Factura enero.pdf",
      type: "document",
    },
  ],
  next_cursor: null,
};

describe("SearchView", () => {
  it("renders one list in relevance order, with where each result is and without scores or badges", async () => {
    render(<SearchView client={makeClient(groupedResponse)} />);

    const list = await screen.findByRole("region", { name: "Resultados de búsqueda" });
    expect(
      within(list)
        .getAllByRole("heading", { level: 3 })
        .map((heading) => heading.textContent),
    ).toEqual(["Factura enero.pdf", "IMG_001.jpg"]);
    expect(within(list).getByText("Factura / 2026 · En Impuestos · Coincide con su texto")).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Factura enero.pdf" })).toHaveAttribute(
      "src",
      "/api/assets/asset-doc/thumbnail",
    );
    // No groups by internal type, no relevance percentage (it read as a progress), no indexing badge, no raw reason.
    expect(screen.queryByRole("heading", { name: "Documento" })).not.toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Foto" })).not.toBeInTheDocument();
    expect(list).not.toHaveTextContent("%");
    expect(screen.queryByRole("progressbar")).not.toBeInTheDocument();
    expect(screen.queryByText("Indexado")).not.toBeInTheDocument();
    expect(screen.queryByText("Coincidio por OCR y tipo de documento")).not.toBeInTheDocument();
  });

  it("updates query parameters and API filters when filters change", async () => {
    window.history.pushState({}, "", "/search?q=factura");
    const calls: SearchRequest[] = [];
    const client = makeClient({ facets: [], items: [], next_cursor: null }, calls);

    render(<SearchView client={client} />);

    await waitFor(() => expect(calls[0]).toEqual(expect.objectContaining({ q: "factura" })));

    fireEvent.change(screen.getByRole("combobox", { name: "Tipo" }), { target: { value: "document" } });
    fireEvent.change(screen.getByLabelText("Desde"), { target: { value: "2026-02-01" } });

    await waitFor(() =>
      expect(calls).toContainEqual(
        expect.objectContaining({
          dateFrom: "2026-02-01",
          q: "factura",
          type: "document",
        }),
      ),
    );
    expect(window.location.search).toContain("type=document");
    expect(window.location.search).toContain("date_from=2026-02-01");
    // No field asks for a raw folder id.
    expect(screen.queryByLabelText("Carpeta")).not.toBeInTheDocument();
  });

  it("filters by device from the response's devices facet", async () => {
    window.history.pushState({}, "", "/search?q=playa");
    const calls: SearchRequest[] = [];
    const client = makeClient(
      { devices: [{ id: "dev-phone", name: "Pixel de Ana" }], facets: [], items: [], next_cursor: null },
      calls,
    );

    render(<SearchView client={client} />);

    const device = await screen.findByRole("combobox", { name: "Dispositivo" });
    fireEvent.change(device, { target: { value: "dev-phone" } });

    await waitFor(() => expect(calls).toContainEqual(expect.objectContaining({ deviceId: "dev-phone", q: "playa" })));
    expect(window.location.search).toContain("device_id=dev-phone");
    expect(screen.getByText("1 filtro activo")).toBeInTheDocument();
  });

  it("hides the device filter when the backend reports no devices", async () => {
    window.history.pushState({}, "", "/search?q=playa");
    render(<SearchView client={makeClient({ facets: [], items: [], next_cursor: null })} />);
    await screen.findByRole("combobox", { name: "Tipo" });
    expect(screen.queryByRole("combobox", { name: "Dispositivo" })).not.toBeInTheDocument();
  });

  it("counts active filters and clears them while keeping the query", async () => {
    window.history.pushState({}, "", "/search?q=factura&folder_id=folder-7&date_from=2026-02-01");

    render(<SearchView client={makeClient({ facets: [], items: [], next_cursor: null })} />);

    expect(await screen.findByText("2 filtros activos")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Limpiar filtros" }));

    expect(screen.queryByText(/filtros? activos?/)).not.toBeInTheDocument();
    expect(window.location.search).toBe("?q=factura");
  });
});

describe("TopSearch", () => {
  it("focuses the global search input with Ctrl+K", () => {
    render(<TopSearch onSubmit={vi.fn()} />);

    fireEvent.keyDown(document, { ctrlKey: true, key: "k" });

    expect(screen.getByRole("searchbox", { name: "Búsqueda global" })).toHaveFocus();
  });

  it("shows the query whose results are on screen and follows it when it changes", () => {
    const { rerender } = render(<TopSearch onSubmit={vi.fn()} query="factura" />);
    const box = screen.getByRole("searchbox", { name: "Búsqueda global" });
    expect(box).toHaveValue("factura");

    rerender(<TopSearch onSubmit={vi.fn()} query="" />);
    expect(box).toHaveValue("");
  });

  it("submits what was typed", () => {
    const onSubmit = vi.fn();
    render(<TopSearch onSubmit={onSubmit} />);
    const box = screen.getByRole("searchbox", { name: "Búsqueda global" });

    fireEvent.change(box, { target: { value: "contabilidad" } });
    fireEvent.submit(box.closest("form")!);

    expect(onSubmit).toHaveBeenCalledWith("contabilidad");
  });

  it("clears the text only, keeping the results of all of Bento on screen", () => {
    const onSubmit = vi.fn();
    render(<TopSearch onSubmit={onSubmit} query="factura" />);

    fireEvent.click(screen.getByRole("button", { name: "Borrar búsqueda" }));

    expect(screen.getByRole("searchbox", { name: "Búsqueda global" })).toHaveValue("");
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it("in Photos, says it searches Photos and clearing goes back to the timeline", () => {
    const onSubmit = vi.fn();
    render(<TopSearch context="photos" onSubmit={onSubmit} query="playa" />);
    expect(screen.getByRole("searchbox", { name: "Buscar en Fotos" })).toHaveAttribute(
      "placeholder",
      "Buscar en tus fotos…",
    );

    fireEvent.click(screen.getByRole("button", { name: "Borrar búsqueda" }));

    expect(onSubmit).toHaveBeenCalledWith("");
  });
});

function makeClient(response: SearchResponse, calls: SearchRequest[] = []): SearchApi {
  return {
    search: vi.fn(async (request: SearchRequest) => {
      calls.push(request);
      return response;
    }),
  };
}
