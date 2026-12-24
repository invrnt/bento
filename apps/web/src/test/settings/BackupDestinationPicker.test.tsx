import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BackupSource } from "../../api/backup";
import { clearToasts } from "../../components/Toast";
import { BackupDestinationPicker } from "../../features/settings/backup/BackupDestinationPicker";
import { SpaceProvider } from "../../features/spaces/SpaceContext";
import { FakeHttpError, fakeApi } from "../core/testkit";
import { makeSpacesData, personalSpace } from "../spaces/fixtures";

afterEach(() => {
  cleanup();
  act(() => clearToasts());
});

const makeSource = (overrides: Partial<BackupSource> = {}): BackupSource => ({
  bytes_pending: 0,
  enabled: true,
  error: null,
  files_done: 0,
  files_pending: 0,
  files_total: 0,
  id: "src_1",
  label: "Cámara",
  last_scan_at: null,
  one_shot: false,
  path: "/home/ana/Cámara",
  since_ms: null,
  space_ended_files: 0,
  space_id: "personal",
  state: "idle",
  ...overrides,
});

function setUp(source: BackupSource, { data = makeSpacesData(), latest = source } = {}) {
  const api = fakeApi({
    "GET /backup/sources": { items: [latest] },
    "PATCH /backup/sources/src_1": { ...source, since_ms: 1, space_id: "spc_fam" },
  });
  const onChanged = vi.fn();
  render(
    <SpaceProvider data={data} spaceId="personal">
      <BackupDestinationPicker client={api.client} onChanged={onChanged} source={source} />
    </SpaceProvider>,
  );
  const select = () => screen.getByRole("combobox", { name: "Guardar «Cámara» en" });
  return {
    api,
    onChanged,
    patches: () => api.callsTo("PATCH /backup/sources/src_1").map((call) => call.body),
    pick: (value: string) => fireEvent.change(select(), { target: { value } }),
    select,
  };
}

describe("BackupDestinationPicker", () => {
  it("shows nothing when there is no other space", () => {
    setUp(makeSource(), { data: makeSpacesData({ spaces: [personalSpace] }) });
    expect(screen.queryByRole("combobox")).not.toBeInTheDocument();
  });

  it("changes nothing until who will see it is confirmed", async () => {
    const { onChanged, patches, pick, select } = setUp(makeSource());
    expect(select()).toHaveValue("personal");
    pick("spc_fam");
    const dialog = screen.getByRole("dialog", { name: "¿Guardar «Cámara» en Familia?" });
    expect(within(dialog).getByText("Los verán todas las personas de Familia.")).toBeInTheDocument();
    expect(within(dialog).getByText(/la primera vez que Bento lo vio/)).toBeInTheDocument();
    const cancel = within(dialog).getByRole("button", { name: "Cancelar" });
    expect(cancel).toHaveFocus();
    fireEvent.click(cancel);
    expect(patches()).toEqual([]);
    expect(select()).toHaveValue("personal");

    pick("spc_fam");
    const confirm = screen.getByRole("button", { name: "Guardar en Familia" });
    await waitFor(() => expect(confirm).toBeEnabled());
    fireEvent.click(confirm);
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(1));
    expect(patches()).toEqual([{ space_id: "spc_fam" }]);
  });

  it("asks what the folder already had only when it goes back to my space", async () => {
    const { onChanged, patches, pick } = setUp(makeSource({ since_ms: 1_700_000_000_000, space_id: "spc_fam" }));
    pick("personal");
    fireEvent.click(await screen.findByRole("checkbox", { name: /Incluir lo que la carpeta ya tenía/ }));
    fireEvent.click(screen.getByRole("button", { name: "Guardar en Mi espacio" }));
    await waitFor(() => expect(onChanged).toHaveBeenCalled());
    expect(patches()).toEqual([{ since_ms: null, space_id: "personal" }]);
  });

  it("counts again the files of an ended space before they are sent anywhere", async () => {
    const source = makeSource({ space_ended_files: 12 });
    const { pick, select } = setUp(source, { latest: { ...source, space_ended_files: 37 } });
    expect(select()).toHaveValue("");
    expect(screen.getByRole("status")).toHaveTextContent("12 archivos se quedaron sin copia");
    pick("spc_fam");
    expect(await screen.findByText(/se enviarán a Familia 37 archivos/)).toBeInTheDocument();
  });

  it("does not let anyone confirm without that count", async () => {
    const { api, patches, pick } = setUp(makeSource({ error: "space_ended", space_id: "spc_old", state: "paused" }));
    api.on("GET /backup/sources", () => {
      throw new FakeHttpError(500, "server_error");
    });
    expect(screen.getByRole("status")).toHaveTextContent("Ese espacio ya no está");
    pick("spc_fam");
    expect(await screen.findByRole("alert")).toHaveTextContent("No se pudo comprobar");
    expect(screen.getByRole("button", { name: "Guardar en Familia" })).toBeDisabled();
    expect(patches()).toEqual([]);
  });

  it("says since when the files go along if the folder's own space ended", async () => {
    const ended = { error: "space_ended", space_id: "spc_old", state: "paused" } as const;
    const { pick } = setUp(makeSource({ ...ended, since_ms: new Date(2026, 11, 3, 12).getTime() }));
    pick("spc_fam");
    expect(await screen.findByText(/^También irá lo que llegó a la carpeta desde el 3 de diciembre/)).toBeVisible();
    expect(screen.queryByText(/a partir de ahora/)).not.toBeInTheDocument();
    cleanup();

    setUp(makeSource(ended)).pick("spc_fam");
    expect(await screen.findByText(/^También irá todo lo que hay en la carpeta/)).toBeVisible();
  });

  it("does not say it is done when the answer shows that nothing changed", async () => {
    const source = makeSource({ space_ended_files: 12 });
    const { api, pick } = setUp(source);
    api.on("PATCH /backup/sources/src_1", { ...source, space_ended_files: 3, space_id: "spc_fam" });
    pick("spc_fam");
    const confirm = screen.getByRole("button", { name: "Guardar en Familia" });
    await waitFor(() => expect(confirm).toBeEnabled());
    fireEvent.click(confirm);
    expect(await screen.findByRole("alert")).toHaveTextContent("El cambio no se aplicó");
    expect(screen.getByText(/se enviarán a Familia 3 archivos/)).toBeInTheDocument();
    expect(screen.queryByText(/^Listo/)).not.toBeInTheDocument();
  });

  it("cannot be closed while it is being saved", async () => {
    const { api, onChanged, pick } = setUp(makeSource());
    let answer: () => void = () => undefined;
    api.on(
      "PATCH /backup/sources/src_1",
      () => new Promise((resolve) => (answer = () => resolve(makeSource({ since_ms: 1, space_id: "spc_fam" })))),
    );
    pick("spc_fam");
    const confirm = screen.getByRole("button", { name: "Guardar en Familia" });
    await waitFor(() => expect(confirm).toBeEnabled());
    fireEvent.click(confirm);
    expect(await screen.findByText(/^Preparando…/)).toHaveFocus();
    fireEvent.keyDown(document, { key: "Escape" });
    fireEvent.click(screen.getByRole("button", { name: "Cerrar" }));
    expect(screen.getByRole("button", { name: "Cancelar" })).toBeDisabled();
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    await act(async () => answer());
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(onChanged).toHaveBeenCalledTimes(1);
  });
});
