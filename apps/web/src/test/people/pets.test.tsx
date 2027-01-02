import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createPeopleApi, type PeopleApi } from "../../api/people";
import { clearToasts, ToastViewport } from "../../components/Toast";
import { cropSourceSize, cropStyle, FaceCrop } from "../../features/people/FaceCrop";
import { analysisProgress, PeoplePage } from "../../features/people/PeoplePage";
import { findSameName } from "../../features/people/PersonActions";
import { facesOf, PersonPage } from "../../features/people/PersonPage";
import { PhotoPeople } from "../../features/people/PhotoPeople";
import { PeopleSection } from "../../features/settings/PeopleSection";
import { listing, makeApi, person, pet, photoFace, ready } from "./fixtures";

vi.mock("../../features/photos/PhotosPage", () => ({
  PhotosPage: ({
    pageAction,
    title,
  }: {
    pageAction: { label: string; run: (ids: string[]) => void };
    title: unknown;
  }) => (
    <div>
      <h1>{title as never}</h1>
      <button onClick={() => pageAction.run(["a1"])} type="button">
        {pageAction.label}
      </button>
    </div>
  ),
}));

afterEach(() => clearToasts());

const ana = person("person_ana", "Ana", 12);
const stranger = person("grp_1", null, 4);
const luna = pet("person_luna", "Luna", 30);
const cat = pet("grp_2", null, 9);

function renderPage(api: PeopleApi) {
  render(
    <>
      <PeoplePage api={api} />
      <ToastViewport />
    </>,
  );
}

async function openMenu(name: string, item: string) {
  fireEvent.click(await screen.findByRole("button", { name: `Acciones de ${name}` }));
  fireEvent.click(await screen.findByRole("menuitem", { name: item }));
}

async function typeName(dialog: HTMLElement, value: string) {
  fireEvent.change(within(dialog).getByLabelText("Nombre"), { target: { value } });
}

describe("pet crops", () => {
  it("shows the whole animal, centred and inside the photo", () => {
    // 1.08 of the box: a square of 54 % of the width around the middle.
    expect(cropStyle([0.25, 0.25, 0.5, 0.5], 1, "cat")).toEqual({
      left: "-42.593%",
      top: "-42.593%",
      width: "185.185%",
    });
    // Wider than a square can be in this photo: its full height, still centred on the animal.
    expect(cropStyle([0.1, 0, 0.8, 1], 2, "dog")).toEqual({ left: "-50%", top: "0%", width: "200%" });
    expect(cropSourceSize([0, 0, 0.5, 0.5], 224, "cat")).toBe(512);
    expect(cropSourceSize([0, 0, 1, 1], 512, "cat")).toBe(512);
  });

  it("is a rounded square for pets and a circle for people", () => {
    const { container, rerender } = render(<FaceCrop kind="cat" size={112} />);
    expect(container.firstElementChild).toHaveClass("rounded-xl");
    expect(container.querySelector(".lucide-cat")).not.toBeNull();
    rerender(<FaceCrop kind="dog" size={112} />);
    expect(container.querySelector(".lucide-dog")).not.toBeNull();
    rerender(<FaceCrop kind="person" size={112} />);
    expect(container.firstElementChild).toHaveClass("rounded-full");
  });
});

describe("analysis progress", () => {
  it("looks for faces first and then for pets, where pets can be found", () => {
    const pets = { ...ready, pets_analyzed: 5, pets_available: true };
    expect(analysisProgress({ ...pets, analyzed: 10 })).toEqual({ done: 10, stage: "faces", total: 40 });
    expect(analysisProgress(pets)).toEqual({ done: 5, stage: "pets", total: 40 });
    expect(analysisProgress({ ...pets, pets_available: false })).toEqual({ done: 5, stage: "pets", total: 40 });
    expect(analysisProgress({ ...pets, pets_analyzed: 0 })).toEqual({ done: 0, stage: "pets", total: 40 });
    expect(analysisProgress({ ...pets, pets_analyzed: 0, pets_available: false })).toBeNull();
    expect(analysisProgress({ ...pets, pets_analyzed: 40 })).toBeNull();
    expect(analysisProgress({ ...pets, enabled: false })).toBeNull();
  });
});

describe("people and pets on the page", () => {
  it("lists named people, pets and unnamed people, each with its count", async () => {
    renderPage(
      makeApi({ listPeople: listing([ana, luna, cat, stranger], { pets_analyzed: 8, pets_available: true }) }),
    );
    const pets = await screen.findByRole("region", { name: "Mascotas" });
    expect(screen.getByRole("heading", { level: 1, name: "Personas y mascotas" })).toBeInTheDocument();
    expect(screen.getAllByRole("heading", { level: 2 }).map((heading) => heading.textContent)).toEqual([
      "Personas 1",
      "Mascotas 2",
      "Personas sin nombre 1",
    ]);
    expect(
      within(pets)
        .getAllByRole("button", { name: /^Ver las fotos|sin nombre, / })
        .map((tile) => tile.getAttribute("aria-label")),
    ).toEqual(["Ver las fotos de Luna", "Mascota sin nombre, 9 fotos"]);
    expect(within(pets).getByRole("button", { name: "¿Cómo se llama?" })).toBeInTheDocument();
    expect(screen.getByText("Buscando mascotas · 8 de 40")).toBeInTheDocument();
  });

  it("filters with the keyboard", async () => {
    renderPage(makeApi({ listPeople: listing([ana, luna, stranger]) }));
    const all = await screen.findByRole("radio", { name: "Todo" });
    fireEvent.keyDown(all, { key: "ArrowRight" });
    expect(screen.getByRole("radio", { name: "Personas" })).toHaveFocus();
    expect(screen.queryByRole("region", { name: "Mascotas" })).toBeNull();
    expect(screen.getByRole("region", { name: "Personas sin nombre" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("radio", { name: "Mascotas" }));
    expect(screen.getAllByRole("region", { name: /Personas|Mascotas/ })).toHaveLength(1);
  });

  it("has no filter with only one of the two", async () => {
    renderPage(makeApi({ listPeople: listing([luna, cat]) }));
    await screen.findByRole("region", { name: "Mascotas" });
    expect(screen.queryByRole("radiogroup")).toBeNull();
  });

  it("says it is looking for pets when there is nothing yet", async () => {
    renderPage(makeApi({ listPeople: listing([], { pets_analyzed: 3, pets_available: true }) }));
    expect(await screen.findByText("Buscando mascotas en tus fotos · 3 de 40")).toBeInTheDocument();
    expect(screen.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "8");
  });
});

describe("pet actions", () => {
  it("names a pet in its own words", async () => {
    const api = makeApi({
      listPeople: listing([cat]),
      update: vi.fn().mockResolvedValue(pet("person_michi", "Michi", 9)),
    });
    renderPage(api);
    fireEvent.click(await screen.findByRole("button", { name: "¿Cómo se llama?" }));
    const dialog = await screen.findByRole("dialog", { name: "Ponle nombre a tu mascota" });
    await typeName(dialog, "Michi");
    fireEvent.click(within(dialog).getByRole("button", { name: "Guardar" }));
    await waitFor(() => expect(api.update).toHaveBeenCalledWith("grp_2", { name: "Michi" }));
    expect(await screen.findByText("Ahora se llama Michi")).toBeInTheDocument();
  });

  it("merges pets with pets only", async () => {
    const api = makeApi({ listPeople: listing([ana, luna, cat]), merge: vi.fn().mockResolvedValue(luna) });
    renderPage(api);
    await openMenu("Mascota sin nombre", "Unir con…");
    const picker = await screen.findByRole("dialog", { name: "Unir con otra mascota" });
    const choice = await within(picker).findByRole("button", { name: /Luna/ });
    expect(within(picker).queryByText("Ana")).toBeNull();
    fireEvent.click(choice);
    const confirm = await screen.findByRole("dialog", { name: "Unir mascotas" });
    fireEvent.click(within(confirm).getByRole("button", { name: "Unir" }));
    await waitFor(() => expect(api.merge).toHaveBeenCalledWith("grp_2", "person_luna"));
  });

  it("says when there is no other pet to merge with", async () => {
    renderPage(makeApi({ listPeople: listing([ana, luna]) }));
    await openMenu("Luna", "Unir con…");
    expect(await screen.findByText("No hay otras mascotas.")).toBeInTheDocument();
  });

  it("hides what is not a pet and can undo it", async () => {
    const hidden = pet("person_h", null, 9, { hidden: true });
    const api = makeApi({ listPeople: listing([luna, cat]), update: vi.fn().mockResolvedValue(hidden) });
    renderPage(api);
    await openMenu("Mascota sin nombre", "No es una mascota");
    await waitFor(() => expect(api.update).toHaveBeenCalledWith("grp_2", { hidden: true }));
    expect(await screen.findByText("Listo, ya no aparecerá en tus mascotas")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Deshacer/ }));
    await waitFor(() => expect(api.update).toHaveBeenCalledWith("person_h", { hidden: false }));
  });

  it("does not offer that for a named pet or a person", async () => {
    renderPage(makeApi({ listPeople: listing([luna, stranger]) }));
    for (const name of ["Luna", "Persona sin nombre"]) {
      const trigger = await screen.findByRole("button", { name: `Acciones de ${name}` });
      fireEvent.click(trigger);
      expect(await screen.findByRole("menuitem", { name: "Ocultar" })).toBeInTheDocument();
      expect(screen.queryByRole("menuitem", { name: "No es una mascota" })).toBeNull();
      fireEvent.click(trigger);
    }
  });
});

describe("a name that is taken", () => {
  it("finds it whatever the case and the accents, on the same side only", () => {
    const sofia = person("person_sofia", "Sofía");
    const sofiaCat = pet("person_cat", "Sofia");
    expect(findSameName([sofia, sofiaCat], stranger, "  SOFIA ")).toBe(sofia);
    expect(findSameName([sofia, sofiaCat], cat, "sofía")).toBe(sofiaCat);
    expect(findSameName([sofia], sofia, "Sofía")).toBeNull();
    expect(findSameName([sofia, stranger], ana, " ")).toBeNull();
  });

  it("offers to merge instead of making a second one", async () => {
    const api = makeApi({ listPeople: listing([ana, luna, cat]), merge: vi.fn().mockResolvedValue(luna) });
    renderPage(api);
    fireEvent.click(await screen.findByRole("button", { name: "¿Cómo se llama?" }));
    const dialog = await screen.findByRole("dialog", { name: "Ponle nombre a tu mascota" });
    await typeName(dialog, "luna ");
    expect(await within(dialog).findByText("Ya tienes a Luna. ¿Es la misma?")).toBeInTheDocument();
    const merge = within(dialog).getByRole("button", { name: "Sí, unir" });
    // Enter asks first instead of saving.
    fireEvent.submit(within(dialog).getByLabelText("Nombre"));
    expect(merge).toHaveFocus();
    expect(api.update).not.toHaveBeenCalled();
    fireEvent.click(merge);
    await waitFor(() => expect(api.merge).toHaveBeenCalledWith("grp_2", "person_luna"));
    expect(await screen.findByText("Unidas")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("can save anyway, and words it for people", async () => {
    const api = makeApi({
      listPeople: listing([ana, stranger]),
      update: vi.fn().mockResolvedValue(person("person_2", "Ana", 4)),
    });
    renderPage(api);
    fireEvent.click(await screen.findByRole("button", { name: "Añadir nombre" }));
    const dialog = await screen.findByRole("dialog", { name: "Añadir nombre" });
    await typeName(dialog, "Ana");
    expect(await within(dialog).findByText("Ya tienes a Ana. ¿Es la misma persona?")).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Guardar igual" }));
    await waitFor(() => expect(api.update).toHaveBeenCalledWith("grp_1", { name: "Ana" }));
  });

  it("still names when the list cannot be read", async () => {
    const api = makeApi({ listPeople: listing([cat]), update: vi.fn().mockResolvedValue(luna) });
    renderPage(api);
    const open = await screen.findByRole("button", { name: "¿Cómo se llama?" });
    vi.mocked(api.listPeople).mockRejectedValueOnce(new Error("offline"));
    fireEvent.click(open);
    const dialog = await screen.findByRole("dialog");
    await typeName(dialog, "Luna");
    fireEvent.click(within(dialog).getByRole("button", { name: "Guardar" }));
    await waitFor(() => expect(api.update).toHaveBeenCalledWith("grp_2", { name: "Luna" }));
  });
});

describe("a pet's page and the viewer", () => {
  it("speaks of a pet and removes it by its key", async () => {
    const api = makeApi({
      getPerson: vi.fn().mockResolvedValue(cat),
      photoFaces: vi.fn().mockResolvedValue([photoFace(1000, "grp_2", null, "cat")]),
      removeFaces: vi.fn().mockResolvedValue(cat),
    });
    render(<PersonPage peopleApi={api} personId="grp_2" />);
    fireEvent.click(await screen.findByRole("button", { name: "No es esta mascota" }));
    await waitFor(() => expect(api.removeFaces).toHaveBeenCalledWith("grp_2", ["a1:1000"]));
    expect(screen.getByRole("button", { name: "¿Cómo se llama?" })).toBeInTheDocument();
    expect(document.querySelector('[data-kind="cat"]')).not.toBeNull();
    expect(await facesOf(api, "person_ana", ["a1"])).toEqual([]);
  });

  it("keeps the name in the correction of a named pet", async () => {
    render(<PersonPage peopleApi={makeApi({ getPerson: vi.fn().mockResolvedValue(luna) })} personId="person_luna" />);
    expect(await screen.findByRole("button", { name: "No es Luna" })).toBeInTheDocument();
  });

  it("lists pets on their own line", async () => {
    const api = makeApi({
      photoFaces: vi
        .fn()
        .mockResolvedValue([
          photoFace(0, "person_ana", "Ana"),
          photoFace(1000, "person_luna", "Luna", "cat"),
          photoFace(1001, "grp_2", null, "dog"),
        ]),
    });
    const { container } = render(
      <dl>
        <PhotoPeople api={api} assetId="a1" />
      </dl>,
    );
    await screen.findByRole("link", { name: "Luna" });
    const terms = [...container.querySelectorAll("dt")].map((term) => [
      term.textContent,
      term.nextElementSibling?.textContent,
    ]);
    expect(terms).toEqual([
      ["Personas", "Ana"],
      ["Mascotas", "Luna+1 sin nombre"],
    ]);
    expect(container.querySelector(".lucide-paw-print")).not.toBeNull();
  });
});

describe("the state in settings", () => {
  it("counts faces and pets truthfully", async () => {
    const status = { ...ready, pets: 1234, pets_analyzed: 40, pets_available: true };
    const { unmount } = render(<PeopleSection api={makeApi({ status: vi.fn().mockResolvedValue(status) })} />);
    expect(await screen.findByText("Listo · 61 caras y 1.234 apariciones de mascotas en 40 fotos")).toBeInTheDocument();
    unmount();
    const one = { ...status, analyzed: 1, faces: 1, pets: 1, pets_analyzed: 1, photos: 1 };
    render(<PeopleSection api={makeApi({ status: vi.fn().mockResolvedValue(one) })} />);
    expect(await screen.findByText("Listo · 1 cara y 1 aparición de mascotas en 1 foto")).toBeInTheDocument();
  });

  it("shows one bar, faces first and then pets", async () => {
    const status = { ...ready, pets_analyzed: 10, pets_available: true };
    render(<PeopleSection api={makeApi({ status: vi.fn().mockResolvedValue(status) })} />);
    expect(await screen.findByText("Buscando mascotas · 10 de 40")).toBeInTheDocument();
    expect(screen.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "25");
  });
});

describe("the suggestion routes", () => {
  it("calls them as the contract says", async () => {
    const request = vi.fn().mockResolvedValue({ items: [] });
    const api = createPeopleApi(request);
    expect(await api.suggestions()).toEqual([]);
    await api.answerSuggestion({ different: [], faces: ["a:1000"], same: "person_luna" });
    await api.undoSuggestion({ faces: ["a:1000"], people: ["person_luna"] });
    expect(request.mock.calls).toEqual([
      ["/people/suggestions"],
      [
        "/people/suggestions/answer",
        { body: { different: [], faces: ["a:1000"], same: "person_luna" }, method: "POST" },
      ],
      ["/people/suggestions/undo", { body: { faces: ["a:1000"], people: ["person_luna"] }, method: "POST" }],
    ]);
  });
});
