import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../../api/client";
import type { Space, SpaceMember } from "../../api/spaces";
import { spacesApi } from "../../api/spaces";
import type { TrashItem } from "../../api/trash";
import { clearToasts, ToastViewport } from "../../components/Toast";
import { SpaceProvider } from "../../features/spaces/SpaceContext";
import { TrashPage } from "../../features/trash/TrashPage";
import type { TrashApi } from "../../features/trash/useTrash";
import { makeSpace, makeSpacesData, personalSpace } from "./fixtures";

const now = new Date("2026-12-24T12:00:00Z");
const carlos = { name: "Carlos", user_id: 9 };
const me = { name: "Luis", user_id: 5 };

function item(overrides: Partial<TrashItem>): TrashItem {
  return {
    added_by: me,
    deleted_at: "2026-12-22T12:00:00Z",
    deleted_by: carlos,
    id: "mine",
    name: "mia.jpg",
    purge_at: "2027-01-21T12:00:00Z",
    size_bytes: 2048,
    space_id: "spc_fam",
    thumbnail_url: null,
    type: "asset",
    ...overrides,
  };
}

const items = [item({}), item({ added_by: carlos, id: "his", name: "suya.jpg" })];

function renderTrash(space: Partial<Space> = {}, overrides: Partial<TrashApi> = {}) {
  const api: TrashApi = {
    empty: vi.fn(async () => ({ deferred: [], kept: 1, purged: 1 })),
    list: vi.fn(async () => ({ items, next_cursor: null })),
    purge: vi.fn(async (ids: string[]) => ({ deferred: [], kept: 0, purged: ids.length })),
    restore: vi.fn(async (ids: string[]) => ({ restored: ids.length })),
    ...overrides,
  };
  render(
    <SpaceProvider data={makeSpacesData({ spaces: [personalSpace, makeSpace(space)] })} spaceId="spc_fam">
      <TrashPage api={api} now={now} />
      <ToastViewport />
    </SpaceProvider>,
  );
  return api;
}

const menuOf = async (name: string) => {
  fireEvent.click(await screen.findByRole("button", { name: `Acciones para ${name}` }));
  return screen.findByRole("menu");
};
const onlyTheirs = "Solo quien lo añadió o Ana puede borrarlo para siempre";

beforeEach(() => {
  vi.spyOn(spacesApi, "listMembers").mockResolvedValue({
    items: [{ me: false, user_id: 9 } as SpaceMember, { me: true, user_id: 5 } as SpaceMember],
  });
});
afterEach(() => {
  act(() => clearToasts());
  vi.restoreAllMocks();
});

describe("the trash of a shared space", () => {
  it("says who deleted each item, and offers to delete forever only what this person added", async () => {
    renderTrash();
    expect(await screen.findAllByText(/Eliminado por Carlos · (?:hace 2 días|anteayer)/)).toHaveLength(2);
    // Its own item has no note once it is known who this person is.
    await waitFor(() => expect(screen.getAllByText(onlyTheirs)).toHaveLength(1));

    const menu = await menuOf("suya.jpg");
    expect(within(menu).getByRole("menuitem", { name: "Restaurar" })).toBeInTheDocument();
    expect(within(menu).queryByRole("menuitem", { name: "Borrar para siempre" })).not.toBeInTheDocument();
  });

  it("offers everything to the organizer without asking for the people", async () => {
    renderTrash({ role: "owner" });
    const menu = await menuOf("suya.jpg");
    expect(within(menu).getByRole("menuitem", { name: "Borrar para siempre" })).toBeInTheDocument();
    expect(screen.queryByText(onlyTheirs)).not.toBeInTheDocument();
    expect(spacesApi.listMembers).not.toHaveBeenCalled();
  });

  it("says what emptying leaves, before and after, and shows what stayed", async () => {
    const list = vi
      .fn<TrashApi["list"]>()
      .mockResolvedValueOnce({ items, next_cursor: null })
      .mockResolvedValue({ items: [items[1]], next_cursor: null });
    const api = renderTrash({}, { list });
    await waitFor(() => expect(screen.getAllByText(onlyTheirs)).toHaveLength(1));

    fireEvent.click(screen.getByRole("button", { name: "Vaciar papelera" }));
    const dialog = screen.getByRole("dialog", { name: "Vaciar la papelera" });
    expect(dialog).toHaveTextContent("1 elemento se queda: lo añadió otra persona.");
    fireEvent.click(within(dialog).getByRole("button", { name: "Vaciar papelera" }));

    expect(await screen.findByText(/^Se borró 1 elemento para siempre\. 1 elemento se queda/)).toBeInTheDocument();
    expect(api.empty).toHaveBeenCalledOnce();
    expect(screen.getByText("suya.jpg")).toBeInTheDocument();
    expect(screen.queryByText("mia.jpg")).not.toBeInTheDocument();
    // Nothing left that this person may delete.
    expect(screen.queryByRole("button", { name: "Vaciar papelera" })).not.toBeInTheDocument();
  });

  it("asks only for the chosen items that can go", async () => {
    const api = renderTrash();
    await waitFor(() => expect(screen.getAllByText(onlyTheirs)).toHaveLength(1));
    fireEvent.click(screen.getByRole("checkbox", { name: "Seleccionar todo" }));
    const bar = screen.getByRole("region", { name: "Selección de la papelera" });
    fireEvent.click(within(bar).getByRole("button", { name: "Borrar para siempre" }));
    const dialog = screen.getByRole("dialog", { name: "Borrar para siempre" });
    expect(dialog).toHaveTextContent("1 elemento se queda");
    fireEvent.click(within(dialog).getByRole("button", { name: "Borrar para siempre" }));
    await waitFor(() => expect(api.purge).toHaveBeenCalledWith(["mine"]));
  });

  it("explains a refusal of the engine", async () => {
    const refusal = { error: { code: "space_purge_not_allowed", details: {}, message: "no" } };
    renderTrash({}, { purge: vi.fn(async () => Promise.reject(new ApiError("Forbidden", 403, refusal))) });
    await waitFor(() => expect(screen.getAllByText(onlyTheirs)).toHaveLength(1));
    const menu = await menuOf("mia.jpg");
    fireEvent.click(within(menu).getByRole("menuitem", { name: "Borrar para siempre" }));
    const dialog = screen.getByRole("dialog", { name: "Borrar para siempre" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Borrar para siempre" }));
    await waitFor(() => expect(screen.getAllByText(onlyTheirs)).toHaveLength(2));
  });
});
