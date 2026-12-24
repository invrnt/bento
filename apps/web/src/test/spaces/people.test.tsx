import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Space } from "../../api/spaces";
import { clearToasts, ToastViewport } from "../../components/Toast";
import { safetyEmojiKeys, safetyEmojiName } from "../../features/spaces/people/emojiNames";
import { SpacePeoplePage } from "../../features/spaces/people/SpacePeoplePage";
import { useSpaces } from "../../features/spaces/spacesStore";
import { changeStream } from "../../lib/changeStream";
import { FakeHttpError, installMemoryStorage } from "../core/testkit";
import { makeSpace, personalSpace } from "./fixtures";
import {
  ana,
  ended,
  makeInvite,
  makeMember,
  makeRequest,
  otherEmojis,
  owned,
  routeSpaces,
  tenEmojis,
} from "./peopleKit";

/** The page as `App` gives it its space: the one of the last list. */
function Page({ initial }: { initial: Space }) {
  const { data } = useSpaces();
  const space = data?.spaces.find((candidate) => candidate.id === initial.id) ?? initial;
  return (
    <>
      <SpacePeoplePage space={space} />
      <ToastViewport />
    </>
  );
}

const button = (name: RegExp | string) => screen.getByRole("button", { name });
const dialog = () => screen.getByRole("dialog");
const inDialog = (name: RegExp | string) => within(dialog()).getByRole("button", { name });
const list = (items: Space[]) => ({ can_create: true, enabled: true, items: [personalSpace, ...items], limit: 4 });

async function chooseFor(person: string, action: string) {
  fireEvent.click(await screen.findByRole("button", { name: `Opciones de ${person}` }));
  fireEvent.click(screen.getByRole("menuitem", { name: action }));
}

beforeEach(() => installMemoryStorage());
afterEach(() => {
  cleanup();
  act(() => clearToasts());
  vi.restoreAllMocks();
});

describe("Personas", () => {
  it("lists the people with role and marks, and lets the organizer act on the others only", async () => {
    routeSpaces({ "GET /spaces/spc_fam/members": { items: [ana, makeMember({ verified: true })] } });
    render(<Page initial={owned} />);
    expect(screen.getByRole("heading", { level: 1, name: "Familia" })).toBeInTheDocument();
    const rows = within(await screen.findByRole("list")).getAllByRole("listitem");
    expect(rows[0]).toHaveTextContent("AnaTúOrganizador/a");
    expect(within(rows[0]).queryByRole("button")).not.toBeInTheDocument();
    expect(rows[1]).toHaveTextContent("Verificado");
    fireEvent.click(within(rows[1]).getByRole("button", { name: "Opciones de Carlos" }));
    expect(screen.getAllByRole("menuitem").map((item) => item.textContent)).toEqual([
      "Verificar…",
      "Quitar la marca de verificado",
      "Quitar de Familia…",
    ]);
  });

  it("hides from a member what only the organizer can do", async () => {
    const api = routeSpaces(
      {
        "GET /spaces/spc_fam/members": {
          items: [{ ...ana, me: false, safety_emojis: tenEmojis }, makeMember({ me: true, safety_emojis: null })],
        },
      },
      [personalSpace, makeSpace()],
    );
    render(<Page initial={makeSpace()} />);
    fireEvent.click(await screen.findByRole("button", { name: "Opciones de Ana" }));
    expect(screen.getAllByRole("menuitem").map((item) => item.textContent)).toEqual(["Verificar…"]);
    for (const name of ["Invitar", "Cambiar nombre y color", "Reparar", "Eliminar Familia…"]) {
      expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
    }
    expect(button("Salir de Familia…")).toBeInTheDocument();
    expect(api.callsTo("GET /spaces/spc_fam/invites")).toHaveLength(0);
  });

  it("says why the people could not be read and tries again", async () => {
    const api = routeSpaces({
      "GET /spaces/spc_fam/members": () => {
        throw new FakeHttpError(409, "space_not_ready");
      },
    });
    render(<Page initial={owned} />);
    expect(await screen.findByText(/Familia todavía no está listo en este dispositivo/)).toBeInTheDocument();
    api.on("GET /spaces/spc_fam/members", { items: [ana] });
    fireEvent.click(button("Reintentar"));
    expect(await screen.findByText(/Por ahora solo estás tú/)).toBeInTheDocument();
  });

  it("does not invite an eleventh person", async () => {
    const full = makeSpace({ members_count: 10, role: "owner" });
    routeSpaces({}, [personalSpace, full]);
    render(<Page initial={full} />);
    expect(await screen.findByText("Ya son 10 personas, el máximo.")).toBeInTheDocument();
    expect(button("Invitar")).toBeDisabled();
  });

  it("removes someone, and says it is done only when the space says so", async () => {
    const api = routeSpaces({
      "DELETE /spaces/spc_fam/members/9": { member: makeMember(), telegram_removed: false },
    });
    render(<Page initial={owned} />);
    await chooseFor("Carlos", "Quitar de Familia…");
    expect(dialog()).toHaveTextContent("No podrá volver a este espacio con esa cuenta de Telegram.");
    expect(inDialog("Cancelar")).toHaveFocus();

    api.on("GET /spaces", list([{ ...owned, pending_removals: [9] }]));
    fireEvent.click(inDialog("Quitar"));
    expect(await screen.findByText("Quitando…")).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(screen.queryByText("Carlos ya no está en Familia")).not.toBeInTheDocument();

    api.on("GET /spaces", list([owned]));
    api.on("GET /spaces/spc_fam/members", { items: [ana] });
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    expect(await screen.findByText("Carlos ya no está en Familia")).toBeInTheDocument();
  });

  it("changes the notifications of this device", async () => {
    const api = routeSpaces({ "PATCH /spaces/spc_fam": { ...owned, notify: false } });
    render(<Page initial={owned} />);
    const toggle = screen.getByRole("checkbox", { name: "Avisarme de novedades" });
    expect(toggle).toBeChecked();
    api.on("GET /spaces", list([{ ...owned, notify: false }]));
    fireEvent.click(toggle);
    await waitFor(() => expect(toggle).toBeEnabled());
    expect(toggle).not.toBeChecked();
    expect(api.callsTo("PATCH /spaces/spc_fam")[0].body).toEqual({ notify: false });
  });

  it("renames the space", async () => {
    const api = routeSpaces({ "PATCH /spaces/spc_fam": { ...owned, name: "Casa" } });
    render(<Page initial={owned} />);
    button("Cambiar nombre y color").focus();
    fireEvent.click(button("Cambiar nombre y color"));
    const field = screen.getByRole("textbox", { name: "Nombre" });
    expect(field).toHaveFocus();
    fireEvent.change(field, { target: { value: "  " } });
    fireEvent.click(inDialog("Guardar"));
    expect(screen.getByText("Escribe un nombre para el espacio.")).toBeInTheDocument();
    fireEvent.change(field, { target: { value: " Casa " } });
    fireEvent.click(screen.getByRole("radio", { name: "Verde" }));
    api.on("GET /spaces", list([{ ...owned, color: "green", name: "Casa" }]));
    fireEvent.click(inDialog("Guardar"));
    expect(await screen.findByRole("heading", { level: 1, name: "Casa" })).toBeInTheDocument();
    expect(api.callsTo("PATCH /spaces/spc_fam")[0].body).toEqual({ color: "green", name: "Casa" });
    await waitFor(() => expect(button("Cambiar nombre y color")).toHaveFocus());
  });

  const missingKey = (repair?: unknown) => ({
    ...owned,
    error: { code: "space_keys_missing", details: repair === undefined ? {} : { epoch: 3, repair }, message: "" },
  });

  it("names whom a repair removes when a key is missing", async () => {
    const broken = missingKey({ may_lose_content: true, removes: { name: "Beto", user_id: 7 } });
    const api = routeSpaces({ "POST /spaces/spc_fam/repair": { ...broken, repairing: true } }, [personalSpace, broken]);
    render(<Page initial={broken} />);
    expect(screen.getByText("Hay que reparar el acceso a Familia")).toBeInTheDocument();
    fireEvent.click(button("Reparar acceso"));
    expect(dialog()).toHaveTextContent("Bento quitará a Beto de Familia");
    expect(dialog()).toHaveTextContent("Su cuenta de Telegram no podrá volver");
    expect(dialog()).toHaveTextContent("Lo que se añadió con la clave que falta se perderá");
    expect(document.body).not.toHaveTextContent("no se pierde nada");
    expect(inDialog("Cancelar")).toHaveFocus();
    fireEvent.click(inDialog("Reparar de todos modos"));
    await waitFor(() => expect(api.callsTo("POST /spaces/spc_fam/repair")).toHaveLength(1));
  });

  it.each([
    ["nobody", { may_lose_content: true, removes: null }, "nadie saldrá de Familia", /quitará|puede quitar/],
    ["no details", undefined, "puede quitar del espacio a la persona cuyo Bento envió esa clave", /nadie saldrá/],
    [
      "no name",
      { may_lose_content: true, removes: { name: null, user_id: 7 } },
      "puede quitar del espacio",
      /nadie saldrá/,
    ],
  ])("says what a repair does with %s", (_case, repair, said, unsaid) => {
    const broken = missingKey(repair);
    routeSpaces({}, [personalSpace, broken]);
    render(<Page initial={broken} />);
    fireEvent.click(button("Reparar acceso"));
    expect(dialog()).toHaveTextContent(said);
    expect(dialog()).not.toHaveTextContent(unsaid);
    expect(dialog()).toHaveTextContent("se perderá si nadie la recupera");
  });

  it("repairs the access", async () => {
    const api = routeSpaces({ "POST /spaces/spc_fam/repair": { ...owned, repairing: true } });
    render(<Page initial={owned} />);
    fireEvent.click(button("Reparar"));
    expect(dialog()).toHaveTextContent("Nadie sale y no se pierde nada.");
    expect(dialog()).not.toHaveTextContent("no podrá volver");
    api.on("GET /spaces", list([{ ...owned, repairing: true }]));
    fireEvent.click(inDialog("Reparar"));
    expect(await screen.findByText("Reparando el acceso…")).toBeInTheDocument();
  });
});

describe("Verificar", () => {
  it("names each emoji and sends the ones that were on the screen", async () => {
    const api = routeSpaces({
      "POST /spaces/spc_fam/members/9/verify": makeMember({ verified: true }),
    });
    render(<Page initial={owned} />);
    await chooseFor("Carlos", "Verificar…");
    const emojis = within(dialog()).getByRole("list", { name: "Emojis de seguridad" });
    expect(within(emojis).getAllByRole("listitem")).toHaveLength(10);
    expect(within(emojis).getByText("Pulpo")).toBeInTheDocument();
    fireEvent.click(inDialog("Coinciden"));
    expect(await screen.findByText("Verificaste a Carlos")).toBeInTheDocument();
    expect(api.callsTo("POST /spaces/spc_fam/members/9/verify")[0].body).toEqual({
      safety_emojis: tenEmojis,
      verified: true,
    });
  });

  it("asks to compare again when the emojis changed meanwhile", async () => {
    const api = routeSpaces({
      "POST /spaces/spc_fam/members/9/verify": () => {
        throw new FakeHttpError(409, "space_request_changed");
      },
    });
    render(<Page initial={owned} />);
    await chooseFor("Carlos", "Verificar…");
    api.on("GET /spaces/spc_fam/members", { items: [ana, makeMember({ safety_emojis: otherEmojis })] });
    fireEvent.click(inDialog("Coinciden"));
    expect(await screen.findByText(/Los emojis cambiaron mientras los comparabas/)).toBeInTheDocument();
    await waitFor(() => expect(inDialog("Coinciden")).toBeDisabled());
    expect(inDialog("No coinciden")).toBeDisabled();

    api.on("POST /spaces/spc_fam/members/9/verify", makeMember({ verified: true }));
    fireEvent.click(inDialog("Comparar otra vez"));
    fireEvent.click(inDialog("Coinciden"));
    expect(await screen.findByText("Verificaste a Carlos")).toBeInTheDocument();
    expect(api.callsTo("POST /spaces/spc_fam/members/9/verify").at(-1)?.body).toMatchObject({
      safety_emojis: otherEmojis,
    });
  });

  it("tells the organizer that removing is final when they do not match", async () => {
    routeSpaces();
    render(<Page initial={owned} />);
    await chooseFor("Carlos", "Verificar…");
    fireEvent.click(inDialog("No coinciden"));
    expect(dialog()).toHaveTextContent("Esa cuenta de Telegram no podrá volver a este espacio");
    fireEvent.click(inDialog("Quitar a Carlos…"));
    expect(dialog()).toHaveAccessibleName("¿Quitar a Carlos de Familia?");
  });

  it("says when the mark of someone verified could not be taken away", async () => {
    routeSpaces({
      "GET /spaces/spc_fam/members": { items: [ana, makeMember({ verified: true })] },
      "POST /spaces/spc_fam/members/9/verify": () => {
        throw new FakeHttpError(500, "internal_error");
      },
    });
    render(<Page initial={owned} />);
    await chooseFor("Carlos", "Verificar…");
    fireEvent.click(inDialog("No coinciden"));
    expect(await screen.findByText(/No se pudo quitar la marca de verificado de Carlos/)).toBeInTheDocument();
  });

  it("knows the name of the 64 emojis of the engine", () => {
    expect(Object.keys(safetyEmojiKeys)).toHaveLength(64);
    expect(safetyEmojiName("⚓\uFE0F")).toBe("Ancla");
    expect(safetyEmojiName("🫠")).toBe("🫠");
  });
});

describe("requests", () => {
  const keys = { safety_emojis: tenEmojis, sign_pub: "key_a", user_id: 12 };

  it("admits someone new without comparing anything", async () => {
    const approved = makeInvite({
      approved: { name: "Luis", user_id: 12 },
      link: null,
      state: "approved",
      web_link: null,
    });
    const api = routeSpaces({
      "GET /spaces/spc_fam/invites": { items: [makeInvite({ requests: [makeRequest({ is_contact: false })] })] },
      "POST /spaces/spc_fam/invites/inv_1/approve": approved,
    });
    render(<Page initial={owned} />);
    expect(await screen.findByRole("heading", { name: "Luis quiere entrar en Familia" })).toBeInTheDocument();
    expect(screen.getByText(/No está en tus contactos de Telegram/)).toBeInTheDocument();
    api.on("GET /spaces/spc_fam/invites", { items: [approved] });
    fireEvent.click(button("Admitir"));
    expect(await screen.findByText("Dando acceso a Luis…")).toBeInTheDocument();
    expect(api.callsTo("POST /spaces/spc_fam/invites/inv_1/approve")[0].body).toEqual({
      emojis_match: false,
      sign_pub: null,
      user_id: 12,
    });
  });

  it("warns about nobody whose contact status is not known", async () => {
    routeSpaces({
      "GET /spaces/spc_fam/invites": { items: [makeInvite({ requests: [makeRequest({ is_contact: null })] })] },
    });
    render(<Page initial={owned} />);
    expect(await screen.findByRole("heading", { name: "Luis quiere entrar en Familia" })).toBeInTheDocument();
    expect(screen.queryByText(/en tus contactos de Telegram/)).not.toBeInTheDocument();
  });

  it("shows nothing of an invitation that is over", async () => {
    const over = ended(makeInvite({ requests: [makeRequest()] }), { result: "expired" });
    const asked: Array<string | null> = [];
    routeSpaces({
      "GET /spaces/spc_fam/invites": ({ query }: { query: URLSearchParams }) => {
        asked.push(query.get("include_finished"));
        return { items: [over] };
      },
    });
    render(<Page initial={owned} />);
    await screen.findByRole("button", { name: "Opciones de Carlos" });
    expect(asked[0]).toBe("true");
    expect(screen.queryByRole("heading", { name: "Invitaciones" })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Admitir" })).not.toBeInTheDocument();
  });

  it("gives access back only for the key whose emojis were compared", async () => {
    // Telegram has no request of a member to say it.
    const luisBack = makeRequest({ is_contact: null });
    const asking = (sign_pub: string, safety_emojis: string[]) => ({
      items: [makeInvite({ readmissions: [{ ...keys, safety_emojis, sign_pub }], requests: [luisBack] })],
    });
    const api = routeSpaces({
      "GET /spaces/spc_fam/invites": asking("key_a", tenEmojis),
      "POST /spaces/spc_fam/invites/inv_1/approve": () => {
        throw new FakeHttpError(409, "space_request_changed");
      },
    });
    render(<Page initial={owned} />);
    const admit = await screen.findByRole("button", { name: "Devolver acceso" });
    expect(admit).toBeDisabled();
    expect(screen.queryByText(/en tus contactos de Telegram/)).not.toBeInTheDocument();
    fireEvent.click(button("Coinciden"));
    expect(admit).toBeEnabled();

    api.on("GET /spaces/spc_fam/invites", asking("key_b", otherEmojis));
    fireEvent.click(admit);
    expect(await screen.findByText(/La solicitud cambió mientras la veías/)).toBeInTheDocument();
    await waitFor(() => expect(button("Coinciden")).toBeEnabled());
    expect(button("Devolver acceso")).toBeDisabled();

    api.on("POST /spaces/spc_fam/invites/inv_1/approve", makeInvite({ state: "approved" }));
    fireEvent.click(button("Coinciden"));
    fireEvent.click(button("Devolver acceso"));
    await waitFor(() =>
      expect(api.callsTo("POST /spaces/spc_fam/invites/inv_1/approve").at(-1)?.body).toEqual({
        emojis_match: true,
        sign_pub: "key_b",
        user_id: 12,
      }),
    );
  });

  it("does not admit when the emojis differ, and says what removing means", async () => {
    routeSpaces({
      "GET /spaces/spc_fam/invites": { items: [makeInvite({ introduced: [keys], requests: [makeRequest()] })] },
    });
    render(<Page initial={owned} />);
    fireEvent.click(await screen.findByRole("button", { name: "No coinciden" }));
    expect(screen.getByText(/esa cuenta de Telegram no podrá volver a Familia/)).toBeInTheDocument();
    expect(button("Admitir")).toBeDisabled();
  });

  it("turns someone down", async () => {
    const api = routeSpaces({
      "GET /spaces/spc_fam/invites": { items: [makeInvite({ requests: [makeRequest()] })] },
      "POST /spaces/spc_fam/invites/inv_1/reject": makeInvite(),
    });
    render(<Page initial={owned} />);
    const reject = await screen.findByRole("button", { name: "No conozco a esta persona" });
    api.on("GET /spaces/spc_fam/invites", { items: [makeInvite()] });
    fireEvent.click(reject);
    expect(await screen.findByText("No se admitió a Luis")).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("heading", { name: /quiere entrar/ })).not.toBeInTheDocument());
    expect(api.callsTo("POST /spaces/spc_fam/invites/inv_1/reject")[0].body).toEqual({ user_id: 12 });
  });

  it("cancels an invitation", async () => {
    const api = routeSpaces({
      "DELETE /spaces/spc_fam/invites/inv_1": makeInvite({ state: "revoked" }),
      "GET /spaces/spc_fam/invites": { items: [makeInvite()] },
    });
    render(<Page initial={owned} />);
    fireEvent.click(await screen.findByRole("button", { name: /^Cancelar la invitación creada/ }));
    api.on("GET /spaces/spc_fam/invites", { items: [] });
    fireEvent.click(inDialog("Cancelar invitación"));
    expect(await screen.findByText("Invitación cancelada")).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole("heading", { name: "Invitaciones" })).not.toBeInTheDocument());
  });
});

describe("someone who was let in and has not arrived", () => {
  const approved = makeInvite({
    approved: { name: "Luis", user_id: 12 },
    expires_at: "2099-01-10T10:00:00Z",
    link: null,
    qr: null,
    state: "approved",
    web_link: null,
  });
  const luis = makeMember({ added_at: "2026-12-21T10:00:00Z", name: "Luis", user_id: 12, username: "luis" });
  let listeners: Array<() => void> = [];
  /** The engine announces the topic `spaces`. */
  const later = () =>
    act(() => {
      for (const listener of listeners) listener();
    });

  beforeEach(() => {
    listeners = [];
    vi.spyOn(changeStream, "subscribe").mockImplementation((_topics, onChange) => {
      listeners.push(onChange);
      return () => undefined;
    });
  });

  const keys = { safety_emojis: tenEmojis, sign_pub: "key_a", user_id: 12 };

  it("says what cancelling means for someone who may not have opened Bento", async () => {
    const api = routeSpaces({
      "DELETE /spaces/spc_fam/invites/inv_1": ended(approved, { result: "cancelled" }),
      "GET /spaces/spc_fam/invites": { items: [approved] },
    });
    render(<Page initial={owned} />);
    expect(
      await screen.findByText(/Tiene hasta el .*2099.*normalmente podrás enviarle otra invitación/),
    ).toBeInTheDocument();
    fireEvent.click(button("Cancelar el acceso de Luis"));
    expect(dialog()).toHaveAccessibleName("¿Cancelar el acceso de Luis?");
    expect(dialog()).toHaveTextContent("Si su Bento todavía no ha respondido, podrás enviarle otra; si ya respondió");
    expect(inDialog("Volver")).toHaveFocus();
    api.on("GET /spaces/spc_fam/invites", { items: [ended(approved, { result: "cancelled" })] });
    fireEvent.click(inDialog("Cancelar el acceso"));
    expect(await screen.findByText("Se canceló el acceso de Luis")).toBeInTheDocument();
    expect(api.callsTo("DELETE /spaces/spc_fam/invites/inv_1")).toHaveLength(1);
  });

  it("warns that cancelling is final once their Bento answered", async () => {
    routeSpaces({ "GET /spaces/spc_fam/invites": { items: [{ ...approved, introduced: [keys] }] } });
    render(<Page initial={owned} />);
    fireEvent.click(await screen.findByRole("button", { name: "Cancelar el acceso de Luis" }));
    expect(dialog()).toHaveTextContent(
      "esa cuenta de Telegram no podrá entrar en Familia, tampoco con otra invitación",
    );
  });

  it("does not say so of a member who only gets the access back", async () => {
    const before = { ...luis, added_at: "2026-12-02T10:00:00Z" };
    const api = routeSpaces({
      "GET /spaces/spc_fam/invites": { items: [approved] },
      "GET /spaces/spc_fam/members": { items: [ana, before] },
    });
    render(<Page initial={owned} />);
    fireEvent.click(await screen.findByRole("button", { name: "Cancelar el acceso de Luis" }));
    expect(dialog()).toHaveTextContent("Luis seguirá en Familia");
    expect(dialog()).not.toHaveTextContent("no podrá");
    fireEvent.click(inDialog("Volver"));
    api.on("GET /spaces/spc_fam/invites", { items: [ended(approved, { readmission: true, result: "expired" })] });
    later();
    expect(await screen.findByText(/^La invitación de Luis terminó\. .*Sigue en Familia/)).toBeInTheDocument();
    expect(screen.queryByText("Luis ya está en Familia")).not.toBeInTheDocument();
  });

  it.each([
    [{ result: "granted" as const }, "Luis ya está en Familia"],
    [{ result: "expired" as const }, /^Luis no llegó a entrar\. Se acabó el plazo/],
    [{ result: "cancelled" as const }, /^Se canceló el acceso de Luis\. Si su Bento todavía no había respondido/],
    [{ result: "granted" as const, user_id: 30 }, /^Luis no llegó a entrar\. Con esa invitación entró otra persona/],
  ])("tells %o once, when it happens", async (outcome, text) => {
    const api = routeSpaces({ "GET /spaces/spc_fam/invites": { items: [approved] } });
    render(<Page initial={owned} />);
    await screen.findByText("Dando acceso a Luis…");
    api.on("GET /spaces/spc_fam/invites", { items: [ended(approved, outcome)] });
    later();
    expect(await screen.findByText(text)).toBeInTheDocument();
    later();
    await waitFor(() => expect(api.callsTo("GET /spaces/spc_fam/invites")).toHaveLength(3));
    expect(screen.getAllByText(text)).toHaveLength(1);
  });

  it("does not tell how old invitations ended", async () => {
    routeSpaces({ "GET /spaces/spc_fam/invites": { items: [ended(approved, { result: "granted" })] } });
    render(<Page initial={owned} />);
    await screen.findByRole("button", { name: "Opciones de Carlos" });
    expect(screen.queryByText("Luis ya está en Familia")).not.toBeInTheDocument();
  });
});

describe("leaving and deleting", () => {
  const mine = makeSpace();

  it("asks again before losing what was not sent", async () => {
    const api = routeSpaces(
      {
        "POST /spaces/spc_fam/leave": (request: { body: { discard_pending?: boolean } }) => {
          if (request.body.discard_pending) return { left: true };
          throw new FakeHttpError(409, "space_uploads_pending", { changes: 1, pending: 4, uploads: 3 });
        },
      },
      [personalSpace, mine],
    );
    render(<Page initial={mine} />);
    fireEvent.click(button("Salir de Familia…"));
    expect(dialog()).toHaveTextContent("No podrás volver a este espacio con esta cuenta de Telegram.");
    fireEvent.click(inDialog("Salir"));
    expect(await screen.findByText(/3 archivos que añadiste solo están en este dispositivo/)).toBeInTheDocument();
    expect(dialog()).toHaveTextContent("Hiciste cambios que los demás todavía no han recibido.");
    expect(inDialog("Esperar a que se envíen")).toHaveFocus();
    expect(api.callsTo("POST /spaces/spc_fam/leave").map((call) => call.body)).toEqual([{}]);

    api.on("GET /spaces", list([{ ...mine, leaving: true }]));
    fireEvent.click(inDialog("Salir y descartarlo"));
    expect(await screen.findByText("Saliendo de Familia…")).toBeInTheDocument();
    // The same people as in the list, whatever the space counts meanwhile.
    expect(screen.getByText(/^2 personas/)).toBeInTheDocument();
    expect(api.callsTo("POST /spaces/spc_fam/leave").at(-1)?.body).toEqual({ discard_pending: true });
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(screen.queryByRole("button", { name: "Salir de Familia…" })).not.toBeInTheDocument();
  });

  it("deletes only after the name was typed", async () => {
    const api = routeSpaces({ "DELETE /spaces/spc_fam": { deleted: true } });
    render(<Page initial={owned} />);
    fireEvent.click(button("Eliminar Familia…"));
    expect(dialog()).toHaveTextContent("Las 2 personas perderán el acceso");
    const confirm = inDialog("Eliminar para todos");
    expect(confirm).toBeDisabled();
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "familia" } });
    expect(confirm).toBeDisabled();
    fireEvent.change(screen.getByRole("textbox"), { target: { value: "Familia " } });
    api.on("GET /spaces", list([{ ...owned, deleting: true }]));
    fireEvent.click(confirm);
    expect(await screen.findByText("Eliminando Familia…")).toBeInTheDocument();
    expect(api.callsTo("DELETE /spaces/spc_fam")[0].body).toEqual({ confirm_name: "Familia" });
  });
});
