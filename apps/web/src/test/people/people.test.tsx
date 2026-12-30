import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { PeopleApi, PeopleStatus, Person } from "../../api/people";
import { clearToasts, ToastViewport } from "../../components/Toast";
import { cropSourceSize, cropStyle } from "../../features/people/FaceCrop";
import { analysisProgress, PeoplePage } from "../../features/people/PeoplePage";
import { facesOf } from "../../features/people/PersonPage";
import { PhotoPeople } from "../../features/people/PhotoPeople";
import { PeopleSection } from "../../features/settings/PeopleSection";

afterEach(() => clearToasts());

const ready: PeopleStatus = { analyzed: 40, analyzer_available: true, enabled: true, faces: 61, photos: 40 };

function person(id: string, name: string | null, photos = 5, extra: Partial<Person> = {}): Person {
  return {
    cover: { asset_id: `asset_${id}`, box: [0.4, 0.2, 0.2, 0.3], idx: 0 },
    face_count: photos,
    hidden: false,
    id,
    name,
    named: name !== null,
    photo_count: photos,
    ...extra,
  };
}

function makeApi(overrides: Partial<PeopleApi> = {}): PeopleApi {
  return {
    deleteAll: vi.fn().mockResolvedValue(40),
    getPerson: vi.fn(),
    listPeople: vi.fn().mockResolvedValue({ items: [], status: ready }),
    merge: vi.fn(),
    photoFaces: vi.fn().mockResolvedValue([]),
    removeFaces: vi.fn(),
    restoreFaces: vi.fn(),
    setEnabled: vi.fn(async (enabled: boolean) => ({ ...ready, enabled })),
    status: vi.fn().mockResolvedValue(ready),
    unmerge: vi.fn(),
    update: vi.fn(),
    ...overrides,
  };
}

describe("face crops", () => {
  it("frames the face in a square and keeps it inside the photo", () => {
    // A landscape photo (3:2) with a face in the middle.
    expect(cropStyle([0.45, 0.4, 0.1, 0.15], 1.5)).toEqual({ left: "-262.5%", top: "-147.917%", width: "625%" });
    // A face at the top-left corner: the square stops at the edges.
    expect(cropStyle([0, 0, 0.2, 0.2], 1)).toEqual({ left: "0%", top: "0%", width: "312.5%" });
    expect(cropSourceSize([0, 0, 0.5, 0.5], 192)).toBe(256);
    expect(cropSourceSize([0, 0, 0.05, 0.05], 192)).toBe(1024);
  });

  it("reports progress only while photos are left", () => {
    expect(analysisProgress(ready)).toBeNull();
    expect(analysisProgress({ ...ready, analyzed: 10 })).toEqual({ done: 10, total: 40 });
    expect(analysisProgress({ ...ready, analyzed: 10, enabled: false })).toBeNull();
  });
});

describe("PeoplePage", () => {
  it("lists named people first and names a group", async () => {
    const ana = person("person_ana", "Ana", 12);
    const group = person("grp_1", null, 4);
    const api = makeApi({
      listPeople: vi.fn().mockResolvedValue({ items: [ana, group], status: { ...ready, analyzed: 30 } }),
      update: vi.fn().mockResolvedValue(person("person_luis", "Luis", 4)),
    });
    const onOpenPerson = vi.fn();
    render(
      <>
        <PeoplePage api={api} onOpenPerson={onOpenPerson} />
        <ToastViewport />
      </>,
    );

    const list = await screen.findByRole("region", { name: "Personas encontradas" });
    expect(within(list).getByText("Ana")).toBeInTheDocument();
    expect(within(list).getByText("12 fotos")).toBeInTheDocument();
    expect(screen.getByText("Revisando tus fotos · 30 de 40")).toBeInTheDocument();
    fireEvent.click(within(list).getByRole("button", { name: "Ver las fotos de Ana" }));
    expect(onOpenPerson).toHaveBeenCalledWith("person_ana");

    fireEvent.click(within(list).getByRole("button", { name: "Añadir nombre" }));
    const dialog = await screen.findByRole("dialog", { name: "Añadir nombre" });
    fireEvent.change(within(dialog).getByLabelText("Nombre"), { target: { value: "  Luis " } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Guardar" }));
    await waitFor(() => expect(api.update).toHaveBeenCalledWith("grp_1", { name: "Luis" }));
    expect(await screen.findByText("Ahora es Luis")).toBeInTheDocument();
  });

  it("says why the grid is empty", async () => {
    const off = makeApi({ listPeople: vi.fn().mockResolvedValue({ items: [], status: { ...ready, enabled: false } }) });
    const { unmount } = render(<PeoplePage api={off} onOpenSettings={vi.fn()} />);
    expect(await screen.findByText("Personas está apagado")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Abrir Ajustes" })).toBeInTheDocument();
    unmount();

    const phone = makeApi({
      listPeople: vi.fn().mockResolvedValue({
        items: [],
        status: { ...ready, analyzed: 0, analyzer_available: false, enabled: true, faces: 0, photos: 0 },
      }),
    });
    render(<PeoplePage api={phone} />);
    expect(await screen.findByText(/las encuentra Bento en el escritorio/)).toBeInTheDocument();
  });

  it("merges two people after a confirmation and can undo it", async () => {
    const ana = person("person_ana", "Ana");
    const anita = person("person_anita", "Anita");
    const api = makeApi({
      listPeople: vi.fn().mockResolvedValue({ items: [ana, anita], status: ready }),
      merge: vi.fn().mockResolvedValue({ ...ana, photo_count: 10 }),
      unmerge: vi.fn().mockResolvedValue(anita),
    });
    render(
      <>
        <PeoplePage api={api} />
        <ToastViewport />
      </>,
    );
    await screen.findByText("Anita");
    fireEvent.click(screen.getByRole("button", { name: "Acciones de Anita" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Unir con…" }));
    const picker = await screen.findByRole("dialog", { name: "Unir con otra persona" });
    fireEvent.click(await within(picker).findByRole("button", { name: /Ana/ }));
    const confirm = await screen.findByRole("dialog", { name: "Unir personas" });
    expect(within(confirm).getByText("¿Unir a Anita con Ana? Verás todas sus fotos juntas.")).toBeInTheDocument();
    fireEvent.click(within(confirm).getByRole("button", { name: "Unir" }));
    await waitFor(() => expect(api.merge).toHaveBeenCalledWith("person_anita", "person_ana"));
    fireEvent.click(await screen.findByRole("button", { name: "Deshacer" }));
    await waitFor(() => expect(api.unmerge).toHaveBeenCalledWith("person_anita"));
  });
});

describe("a person's photos and the viewer", () => {
  it("finds the person's faces in the chosen photos", async () => {
    const api = makeApi({
      photoFaces: vi.fn(async (assetId: string) =>
        assetId === "a1"
          ? [
              { box: [0, 0, 0.1, 0.1], idx: 0, name: "Ana", person_id: "person_ana", small: false },
              { box: [0.5, 0, 0.1, 0.1], idx: 1, name: null, person_id: "grp_x", small: false },
            ]
          : [{ box: [0, 0, 0.1, 0.1], idx: 2, name: "Ana", person_id: "person_ana", small: false }],
      ),
    });
    expect(await facesOf(api, "person_ana", ["a1", "a2"])).toEqual(["a1:0", "a2:2"]);
  });

  it("names the people in a photo and counts the unnamed ones", async () => {
    const api = makeApi({
      photoFaces: vi.fn().mockResolvedValue([
        { box: [0, 0, 0.1, 0.1], idx: 0, name: "Ana", person_id: "person_ana", small: false },
        { box: [0.5, 0, 0.1, 0.1], idx: 1, name: null, person_id: "grp_x", small: false },
        { box: [0.7, 0, 0.01, 0.01], idx: 2, name: null, person_id: null, small: true },
      ]),
    });
    const onOpenPerson = vi.fn();
    render(
      <dl>
        <PhotoPeople api={api} assetId="a1" onOpenPerson={onOpenPerson} />
      </dl>,
    );
    fireEvent.click(await screen.findByRole("link", { name: "Ana" }));
    expect(onOpenPerson).toHaveBeenCalledWith("person_ana");
    expect(screen.getByText("+1 sin nombre")).toBeInTheDocument();
  });
});

describe("Ajustes › Personas", () => {
  it("turns People off and deletes the face data after a confirmation", async () => {
    const api = makeApi();
    render(
      <>
        <PeopleSection api={api} />
        <ToastViewport />
      </>,
    );
    const toggle = await screen.findByRole("checkbox", { name: /Encontrar personas en mis fotos/ });
    await waitFor(() => expect(toggle).toBeChecked());
    expect(screen.getByText("Listo · 61 caras en 40 fotos")).toBeInTheDocument();
    fireEvent.click(toggle);
    await waitFor(() => expect(api.setEnabled).toHaveBeenCalledWith(false));

    fireEvent.click(screen.getByRole("button", { name: "Borrar los datos de caras" }));
    const dialog = await screen.findByRole("dialog", { name: "¿Borrar los datos de caras?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Borrar los datos de caras" }));
    await waitFor(() => expect(api.deleteAll).toHaveBeenCalled());
    expect(await screen.findByText("Datos de caras borrados")).toBeInTheDocument();
  });
});
