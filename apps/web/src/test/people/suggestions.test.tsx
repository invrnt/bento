import { act, fireEvent, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { PeopleApi, Suggestion } from "../../api/people";
import { clearToasts, ToastViewport } from "../../components/Toast";
import { PeoplePage } from "../../features/people/PeoplePage";
import { useSuggestions } from "../../features/people/useSuggestions";
import type { ChangeStream } from "../../lib/changeStream";
import { listing, makeApi, person, pet, suggestion } from "./fixtures";

afterEach(() => clearToasts());

const luna = pet("person_luna", "Luna", 90);
const toby = pet("person_toby", "Toby", 40, { kind: "dog" });
const first = suggestion("grp_a", [luna], 5);
const second = suggestion("grp_b", [luna, toby], 1);

/** An engine that stops asking about what it was told. */
function engine(questions: Suggestion[], overrides: Partial<PeopleApi> = {}) {
  let open = questions;
  return makeApi({
    answerSuggestion: vi.fn(async ({ faces }) => {
      open = open.filter((item) => !item.faces.some((face) => faces.includes(face)));
    }),
    listPeople: listing([person("person_ana", "Ana"), luna, toby]),
    suggestions: vi.fn(async () => open),
    undoSuggestion: vi.fn(async ({ faces }) => {
      open = questions.filter((item) => open.includes(item) || item.faces.some((face) => faces.includes(face)));
    }),
    ...overrides,
  });
}

async function renderPage(api: PeopleApi) {
  render(
    <>
      <main id="main-content" tabIndex={-1}>
        <PeoplePage api={api} />
      </main>
      <ToastViewport />
    </>,
  );
  await screen.findByRole("region", { name: "Mascotas" });
}

const asks = (name: string) => screen.findByRole("region", { name });

describe("questions about unnamed pets", () => {
  it("shows the crops and moves to the next question as soon as it is answered", async () => {
    let save: () => void = () => undefined;
    const api = engine([first, second], {
      answerSuggestion: vi.fn(() => new Promise<void>((resolve) => (save = resolve))),
    });
    await renderPage(api);
    const card = await asks("¿Es Luna?");
    expect(card.querySelectorAll('[data-kind="cat"]')).toHaveLength(5);
    expect(within(card).getByText("Sale en 5 fotos")).toBeInTheDocument();
    expect(within(card).getByText("1 de 2")).toBeInTheDocument();

    fireEvent.click(within(card).getByRole("button", { name: "Sí, es Luna" }));
    // The answer is still on its way.
    const next = screen.getByRole("region", { name: "¿Quién es?" });
    expect(within(next).getByText("2 de 2")).toBeInTheDocument();
    expect(within(next).getByRole("heading", { name: "¿Quién es?" })).toHaveFocus();
    expect(screen.getByTestId("suggestion-announcer")).toHaveTextContent("Pregunta 2 de 2.");
    expect(screen.getByText("Añadidas 5 fotos a Luna")).toBeInTheDocument();
    await waitFor(() =>
      expect(api.answerSuggestion).toHaveBeenCalledWith({ different: [], faces: first.faces, same: "person_luna" }),
    );
    const reads = vi.mocked(api.listPeople).mock.calls.length;
    await act(async () => save());
    expect(vi.mocked(api.listPeople).mock.calls.length).toBeGreaterThan(reads);
  });

  it("offers one button per candidate, and none of them", async () => {
    const api = engine([second]);
    await renderPage(api);
    const card = await asks("¿Quién es?");
    // One question alone needs no count.
    expect(within(card).queryByText("1 de 1")).toBeNull();
    expect(within(card).getByRole("button", { name: "Es Toby" })).toBeInTheDocument();
    fireEvent.click(within(card).getByRole("button", { name: "Ninguna" }));
    await waitFor(() =>
      expect(api.answerSuggestion).toHaveBeenCalledWith({
        different: ["person_luna", "person_toby"],
        faces: second.faces,
        same: null,
      }),
    );
    expect(screen.queryByRole("region", { name: "¿Quién es?" })).toBeNull();
    expect(screen.getByText("Entendido, no es ninguna de las dos")).toBeInTheDocument();
    expect(screen.getByTestId("suggestion-announcer")).toHaveTextContent("No hay más preguntas.");
    expect(document.getElementById("main-content")).toHaveFocus();
  });

  it("undoes an answer from the toast and asks again", async () => {
    const api = engine([first, second]);
    await renderPage(api);
    fireEvent.click(within(await asks("¿Es Luna?")).getByRole("button", { name: "No" }));
    expect(await screen.findByText("Entendido, no es Luna")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Deshacer/ }));
    const card = screen.getByRole("region", { name: "¿Es Luna?" });
    expect(within(card).getByText("1 de 2")).toBeInTheDocument();
    expect(within(card).getByRole("heading", { name: "¿Es Luna?" })).toHaveFocus();
    await waitFor(() =>
      expect(api.undoSuggestion).toHaveBeenCalledWith({ faces: first.faces, people: ["person_luna"] }),
    );
    expect(api.answerSuggestion).toHaveBeenCalledWith({ different: ["person_luna"], faces: first.faces, same: null });
    await waitFor(() => expect(api.suggestions).toHaveBeenCalledTimes(3));
    expect(screen.getByRole("region", { name: "¿Es Luna?" })).toBeInTheDocument();
  });

  it("puts the question back when the answer could not be saved", async () => {
    const api = engine([first, second], { answerSuggestion: vi.fn().mockRejectedValue(new Error("offline")) });
    await renderPage(api);
    fireEvent.click(within(await asks("¿Es Luna?")).getByRole("button", { name: "Sí, es Luna" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("No se pudo guardar tu respuesta");
    expect(screen.queryByText("Añadidas 5 fotos a Luna")).toBeNull();
    expect(within(screen.getByRole("region", { name: "¿Es Luna?" })).getByText("1 de 2")).toBeInTheDocument();
  });

  it("keeps the answer when the undo fails", async () => {
    const api = engine([first, second], { undoSuggestion: vi.fn().mockRejectedValue(new Error("offline")) });
    await renderPage(api);
    fireEvent.click(within(await asks("¿Es Luna?")).getByRole("button", { name: "Sí, es Luna" }));
    fireEvent.click(await screen.findByRole("button", { name: /Deshacer/ }));
    expect(await screen.findByRole("alert")).toHaveTextContent("No se pudo deshacer tu respuesta.");
    expect(screen.getByRole("region", { name: "¿Quién es?" })).toBeInTheDocument();
  });

  it("does not take the second click of a double click as the next answer", async () => {
    const api = engine([first, suggestion("grp_c", [toby])]);
    await renderPage(api);
    fireEvent.click(within(await asks("¿Es Luna?")).getByRole("button", { name: "Sí, es Luna" }), { detail: 1 });
    const next = screen.getByRole("region", { name: "¿Es Toby?" });
    fireEvent.click(within(next).getByRole("button", { name: "Sí, es Toby" }), { detail: 2 });
    await waitFor(() => expect(api.suggestions).toHaveBeenCalledTimes(2));
    expect(api.answerSuggestion).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("region", { name: "¿Es Toby?" })).toBeInTheDocument();
  });

  it("is hidden among people only, and keeps what was skipped", async () => {
    const api = engine([first, second]);
    await renderPage(api);
    fireEvent.click(within(await asks("¿Es Luna?")).getByRole("button", { name: "Ahora no" }));
    expect(screen.getByRole("region", { name: "¿Quién es?" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("radio", { name: "Personas" }));
    expect(screen.queryByRole("region", { name: "¿Quién es?" })).toBeNull();
    fireEvent.click(screen.getByRole("radio", { name: "Mascotas" }));
    expect(screen.getByRole("region", { name: "¿Quién es?" })).toBeInTheDocument();
    expect(api.answerSuggestion).not.toHaveBeenCalled();
  });

  it("shows nothing when the questions cannot be read", async () => {
    await renderPage(engine([], { suggestions: vi.fn().mockRejectedValue(new Error("404")) }));
    expect(screen.queryByText(/^¿Es |^¿Quién es/)).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("useSuggestions", () => {
  function fakeStream() {
    const listeners = new Set<() => void>();
    const stream: ChangeStream = {
      isOpen: () => true,
      subscribe: (_topics, onChange) => {
        listeners.add(onChange);
        return () => listeners.delete(onChange);
      },
    };
    const change = () =>
      act(async () => {
        for (const listener of listeners) listener();
      });
    return { change, stream };
  }

  it("reads again on a library change, keeps the question on screen and never replays a skipped one", async () => {
    const third = suggestion("grp_c", [toby], 9);
    const suggestions = vi.fn().mockResolvedValue([first, second]);
    const { change, stream } = fakeStream();
    const api = makeApi({ suggestions });
    const { result } = renderHook(() => useSuggestions(api, undefined, stream));
    await waitFor(() => expect(result.current.current?.id).toBe("grp_a"));
    act(() => result.current.skip());
    expect(result.current.current?.id).toBe("grp_b");

    // The skipped group grew, got another id and comes first; a bigger new group does not jump the line either.
    const grown = { ...first, faces: ["new:1000", ...first.faces], id: "grp_z" };
    suggestions.mockResolvedValue([third, grown, second]);
    await change();
    expect(suggestions).toHaveBeenCalledTimes(2);
    expect(result.current.current?.id).toBe("grp_b");
    expect(result.current.next?.id).toBe("grp_c");
    expect(result.current).toMatchObject({ position: 2, total: 3 });
  });

  it("asks about the next candidate of a group that is not the first one", async () => {
    const suggestions = vi.fn().mockResolvedValue([first]);
    const api = makeApi({ suggestions });
    const { result } = renderHook(() => useSuggestions(api, undefined, null));
    await waitFor(() => expect(result.current.current?.id).toBe("grp_a"));
    suggestions.mockResolvedValue([{ ...first, candidates: [luna, toby] }]);
    act(() => result.current.answer(null));
    expect(result.current.current).toBeNull();
    await waitFor(() => expect(result.current.current?.candidates).toEqual([toby]));
  });

  it("saves the answers in order and reads the list once, at the end", async () => {
    const saves: Array<() => void> = [];
    const api = makeApi({
      answerSuggestion: vi.fn(() => new Promise<void>((resolve) => saves.push(resolve))),
      suggestions: vi.fn().mockResolvedValueOnce([first, second]).mockResolvedValue([]),
    });
    const { change, stream } = fakeStream();
    const { result } = renderHook(() => useSuggestions(api, undefined, stream));
    await waitFor(() => expect(result.current.current?.id).toBe("grp_a"));
    act(() => result.current.answer(luna));
    act(() => result.current.answer(toby));
    await waitFor(() => expect(saves).toHaveLength(1));
    await change();
    expect(api.suggestions).toHaveBeenCalledTimes(1);
    await act(async () => saves[0]());
    await waitFor(() => expect(saves).toHaveLength(2));
    expect(api.suggestions).toHaveBeenCalledTimes(1);
    await act(async () => saves[1]());
    await waitFor(() => expect(api.suggestions).toHaveBeenCalledTimes(2));
  });
});
