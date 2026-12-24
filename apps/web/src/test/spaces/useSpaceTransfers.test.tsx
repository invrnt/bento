import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../../api/client";
import type { Space } from "../../api/spaces";
import { Menu } from "../../components/Menu";
import { clearToasts } from "../../components/Toast";
import { SpaceProvider } from "../../features/spaces/SpaceContext";
import type { SpacesData } from "../../features/spaces/spaceModel";
import { disabledSpaces } from "../../features/spaces/spaceModel";
import type { TransfersStore } from "../../features/spaces/transfers/transfersStore";
import { createTransfersStore } from "../../features/spaces/transfers/transfersStore";
import type { TransferSelection } from "../../features/spaces/transfers/useSpaceTransfers";
import { useSpaceTransfers } from "../../features/spaces/transfers/useSpaceTransfers";
import { makeSpace, makeSpacesData, personalSpace } from "./fixtures";
import { makeTransfer, transfersApi } from "./transferFixtures";

afterEach(() => {
  cleanup();
  act(() => clearToasts());
  window.history.pushState({}, "", "/");
});

const picked: TransferSelection = { assetIds: ["a", "b"], folderIds: ["f"] };

function Page({
  onDone,
  selection,
  store,
}: {
  onDone: () => void;
  selection: TransferSelection;
  store: TransfersStore;
}) {
  const transfers = useSpaceTransfers({ onDone, store });
  const items = transfers.itemsFor(selection);
  return (
    <>
      {items.length > 0 ? <Menu items={items} label="Enviar" trigger="Enviar" /> : null}
      {transfers.dialogs}
    </>
  );
}

function setUp({
  data = makeSpacesData(),
  selection = picked,
  spaceId = "personal",
}: {
  data?: SpacesData;
  selection?: TransferSelection;
  spaceId?: string;
} = {}) {
  const api = transfersApi();
  const store = createTransfersStore({ api, stream: null });
  const onDone = vi.fn();
  render(
    <SpaceProvider data={data} spaceId={spaceId}>
      <Page onDone={onDone} selection={selection} store={store} />
    </SpaceProvider>,
  );
  return { api, onDone, store };
}

const withSpaces = (...spaces: Space[]) => makeSpacesData({ spaces: [personalSpace, ...spaces] });
function choose(label: string) {
  fireEvent.click(screen.getByRole("button", { name: "Enviar" }));
  fireEvent.click(screen.getByRole("menuitem", { name: label }));
}

describe("useSpaceTransfers", () => {
  it("offers nothing and asks for nothing with spaces off", () => {
    const { api } = setUp({ data: disabledSpaces });
    expect(screen.queryByRole("button", { name: "Enviar" })).not.toBeInTheDocument();
    expect(api.listTransfers).not.toHaveBeenCalled();
  });

  it("says who will see it, copies the picked items and shows how it goes", async () => {
    const { api } = setUp();
    choose("Copiar a Familia");
    const dialog = screen.getByRole("dialog", { name: "Copiar 3 elementos a Familia" });
    expect(within(dialog).getByText("Los verán todas las personas de Familia.")).toBeInTheDocument();
    expect(api.startTransfer).not.toHaveBeenCalled();

    api.startTransfer.mockResolvedValue({ accepted: 24, transfer_id: "xfer_1" });
    api.listTransfers.mockResolvedValue({ items: [makeTransfer({ copied: 6 })] });
    fireEvent.click(within(dialog).getByRole("button", { name: "Copiar" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(api.startTransfer).toHaveBeenCalledWith({
      asset_ids: ["a", "b"],
      folder_ids: ["f"],
      mode: "copy",
      target_space_id: "spc_fam",
    });
    expect(screen.getByRole("button", { name: "Enviar" })).toHaveFocus();
    const tray = await screen.findByRole("complementary", { name: "Copias y movimientos entre espacios" });
    expect(await within(tray).findByText("6 de 24")).toBeInTheDocument();
    expect(within(tray).getByRole("progressbar")).toHaveAttribute("aria-valuenow", "25");
  });

  it("sends a whole selection by its id alone, and lets it go once it is accepted", async () => {
    const onStarted = vi.fn();
    const { api } = setUp({ selection: { count: 30_000, onStarted, selectionId: "sel_1" } });
    choose("Mover a Familia");
    const dialog = screen.getByRole("dialog", { name: "Mover 30.000 elementos a Familia" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Mover" }));
    await waitFor(() => expect(onStarted).toHaveBeenCalledTimes(1));
    expect(api.startTransfer).toHaveBeenCalledWith({
      mode: "move",
      selection_id: "sel_1",
      target_space_id: "spc_fam",
    });
  });

  it("keeps the dialog, with the reason, when it is refused", async () => {
    const onStarted = vi.fn();
    const { api } = setUp({ selection: { count: 5, onStarted, selectionId: "sel_old" } });
    api.startTransfer.mockRejectedValue(
      new ApiError("Not Found", 404, { error: { code: "selection_not_found", details: {}, message: "" } }),
    );
    choose("Copiar a Familia");
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Copiar" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("La selección caducó");
    expect(onStarted).not.toHaveBeenCalled();
  });

  it("undoes a finished move and tells the page both times", async () => {
    const { api, onDone } = setUp();
    api.startTransfer.mockResolvedValue({ accepted: 24, transfer_id: "xfer_1" });
    const moved = makeTransfer({ copied: 24, done: 24, mode: "move", state: "completed" });
    api.listTransfers.mockResolvedValue({ items: [moved] });
    choose("Mover a Familia");
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Mover" }));
    const undo = await screen.findByRole("button", { name: "Deshacer" });
    expect(onDone).toHaveBeenCalledTimes(1);

    api.undoTransfer.mockResolvedValue({
      ...moved,
      state: "cancelled",
      undoable: false,
      undone_at: "2026-12-24T10:00:00Z",
    });
    fireEvent.click(undo);
    await waitFor(() => expect(onDone).toHaveBeenCalledTimes(2));
    expect(api.undoTransfer).toHaveBeenCalledWith("xfer_1");
    expect(screen.queryByRole("button", { name: "Deshacer" })).not.toBeInTheDocument();
  });

  it("speaks of my space from a shared one, and lists every space when there are several", () => {
    setUp({ spaceId: "spc_fam" });
    fireEvent.click(screen.getByRole("button", { name: "Enviar" }));
    expect(screen.getAllByRole("menuitem").map((item) => item.textContent)).toEqual([
      "Guardar en mi espacio",
      "Mover a mi espacio",
    ]);
    cleanup();

    setUp({ data: withSpaces(makeSpace(), makeSpace({ id: "spc_club", name: "Club" })), spaceId: "spc_fam" });
    fireEvent.click(screen.getByRole("button", { name: "Enviar" }));
    expect(screen.getByText("Copiar a otro espacio")).toBeInTheDocument();
    expect(screen.getAllByRole("menuitem").map((item) => item.textContent)).toEqual([
      "Mi espacio",
      "Club",
      "Mi espacio",
      "Club",
    ]);
  });
});
