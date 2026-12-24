import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { clearToasts, ToastViewport } from "../../components/Toast";
import { SpacesSection } from "../../features/settings/spaces/SpacesSection";
import { CreateSpaceDialog } from "../../features/spaces/create/CreateSpaceDialog";
import { InviteDialog } from "../../features/spaces/people/InviteDialog";
import { FakeHttpError, installMemoryStorage, sequence } from "../core/testkit";
import { makeJoin, makeSpace, personalSpace } from "./fixtures";
import {
  ana,
  ended,
  makeInvite,
  makeMember,
  makeRequest,
  owned,
  routeSpaces,
  secretLink,
  tenEmojis,
} from "./peopleKit";

const button = (name: RegExp | string) => screen.getByRole("button", { name });
const onlyPersonal = { can_create: true, enabled: true, items: [personalSpace], limit: 4 };

function setClipboard(writeText: (text: string) => Promise<void>) {
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
}

beforeEach(() => installMemoryStorage());
afterEach(() => {
  cleanup();
  act(() => clearToasts());
  vi.restoreAllMocks();
  vi.useRealTimers();
  Reflect.deleteProperty(navigator, "clipboard");
});

describe("CreateSpaceDialog", () => {
  function open(routes: Record<string, unknown>) {
    const api = routeSpaces({ "GET /spaces": onlyPersonal, ...routes });
    const props = { onClose: vi.fn(), onCreated: vi.fn() };
    const view = render(<CreateSpaceDialog open {...props} />);
    return { api, props, view };
  }

  it("suggests Familia, creates it and goes straight to inviting", async () => {
    const { api, props } = open({ "POST /spaces": owned, "POST /spaces/spc_fam/invites": makeInvite() });
    expect(screen.getByRole("textbox", { name: "Nombre" })).toHaveValue("Familia");
    fireEvent.click(screen.getByRole("radio", { name: "Verde" }));
    fireEvent.click(button("Crear espacio"));
    expect(screen.getByText("Creando Familia…")).toBeInTheDocument();
    expect(await screen.findByRole("dialog", { name: "Invita a alguien a Familia" })).toBeInTheDocument();
    expect(props.onCreated).toHaveBeenCalledWith(expect.objectContaining({ id: "spc_fam" }));
    expect(api.callsTo("POST /spaces")[0].body).toEqual({
      color: "green",
      creation_id: expect.stringMatching(/^[0-9a-f]{32}$/),
      name: "Familia",
    });
    expect(await screen.findByRole("img", { name: "Código para entrar en Familia" })).toBeInTheDocument();
    expect(api.callsTo("POST /spaces/spc_fam/invites")).toHaveLength(1);
    fireEvent.click(screen.getAllByRole("button", { name: "Cerrar" })[0]);
    expect(props.onClose).toHaveBeenCalledOnce();
  });

  it("says the limit, and lets the name be changed after a sure refusal", async () => {
    open({
      "POST /spaces": () => {
        throw new FakeHttpError(409, "space_limit_reached");
      },
    });
    fireEvent.click(button("Crear espacio"));
    expect(await screen.findByText("Puedes tener hasta 4 espacios compartidos.")).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Nombre" })).toBeEnabled();
  });

  it("asks again for the same creation when the first answer was lost", async () => {
    let attempts = 0;
    const { api, props } = open({
      "POST /spaces": () => {
        attempts += 1;
        if (attempts === 1) throw new FakeHttpError(503, "storage_unavailable");
        if (attempts === 2) throw new TypeError("Failed to fetch");
        return owned;
      },
      "POST /spaces/spc_fam/invites": makeInvite(),
    });
    fireEvent.click(button("Crear espacio"));
    expect(await screen.findByText(/No llegó la confirmación de que Familia está listo/)).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Nombre" })).toBeDisabled();
    fireEvent.click(button("Reintentar"));
    fireEvent.click(await screen.findByRole("button", { name: "Reintentar" }));
    await waitFor(() => expect(props.onCreated).toHaveBeenCalledOnce());
    const bodies = api.callsTo("POST /spaces").map((call) => call.body);
    expect(bodies).toHaveLength(3);
    expect(bodies[1]).toEqual(bodies[0]);
    expect(bodies[2]).toEqual(bodies[0]);
  });

  it("names another creation each time the form is opened", async () => {
    const { api, props, view } = open({
      "POST /spaces": () => {
        throw new FakeHttpError(409, "vault_not_ready");
      },
    });
    fireEvent.click(button("Crear espacio"));
    await waitFor(() => expect(button("Crear espacio")).toBeEnabled());
    view.rerender(<CreateSpaceDialog open={false} {...props} />);
    view.rerender(<CreateSpaceDialog open {...props} />);
    fireEvent.click(button("Crear espacio"));
    await waitFor(() => expect(api.callsTo("POST /spaces")).toHaveLength(2));
    const [first, second] = api
      .callsTo("POST /spaces")
      .map((call) => (call.body as { creation_id: string }).creation_id);
    expect(second).not.toBe(first);
  });
});

describe("InviteDialog", () => {
  it("waits for the space to be published and copies the link without leaving it anywhere", async () => {
    const written: string[] = [];
    setClipboard(async (text) => void written.push(text));
    const pending = new FakeHttpError(409, "space_sync_pending", { reason: "outbox" });
    routeSpaces({ "POST /spaces/spc_fam/invites": sequence(pending, makeInvite()) });
    render(<InviteDialog onClose={vi.fn()} space={owned} />);
    expect(screen.getByText("Preparando la invitación…")).toBeInTheDocument();
    fireEvent.click(await screen.findByRole("button", { name: "Copiar enlace" }, { timeout: 3_000 }));
    expect(await screen.findByRole("button", { name: "Enlace copiado" })).toBeInTheDocument();
    expect(written).toEqual([secretLink]);
    expect(screen.getByText("Verá todo lo que ya hay en Familia.")).toBeInTheDocument();
    expect(document.body.innerHTML).not.toContain("secreto");
    expect(window.location.href).not.toContain("secreto");
    expect(window.localStorage).toHaveLength(0);
  });

  it("shows the link to select when it cannot be copied", async () => {
    setClipboard(async () => {
      throw new Error("denied");
    });
    routeSpaces({ "GET /spaces/spc_fam/invites": { items: [makeInvite()] } });
    render(<InviteDialog invite={makeInvite()} onClose={vi.fn()} space={owned} />);
    fireEvent.click(button("Copiar enlace"));
    expect(await screen.findByRole("textbox", { name: "Enlace de la invitación" })).toHaveValue(secretLink);
  });

  it("explains a full space", async () => {
    routeSpaces({
      "POST /spaces/spc_fam/invites": () => {
        throw new FakeHttpError(409, "space_members_limit");
      },
    });
    render(<InviteDialog onClose={vi.fn()} space={owned} />);
    expect(await screen.findByText(/Familia ya tiene el máximo de personas/)).toBeInTheDocument();
  });

  it("turns into the request, then into the person being in", async () => {
    const expires_at = "2099-01-10T10:00:00Z";
    const asked = makeInvite({ expires_at, requests: [makeRequest()] });
    const approved = makeInvite({ expires_at, approved: { name: "Luis", user_id: 12 }, state: "approved" });
    const api = routeSpaces({
      "GET /spaces/spc_fam/invites": { items: [asked] },
      "POST /spaces/spc_fam/invites/inv_1/approve": () => {
        api.on("GET /spaces/spc_fam/invites", { items: [approved] });
        return approved;
      },
    });
    render(<InviteDialog invite={makeInvite({ expires_at })} onClose={vi.fn()} space={owned} />);
    const dialog = screen.getByRole("dialog");
    expect(await within(dialog).findByText("Está en tus contactos de Telegram")).toBeInTheDocument();
    expect(within(dialog).queryByRole("img")).not.toBeInTheDocument();
    fireEvent.click(button("Admitir"));
    expect(await screen.findByText("Dando acceso a Luis…")).toBeInTheDocument();

    // Being listed as a member is not the end yet: only the engine's `outcome` is.
    api.on("GET /spaces/spc_fam/members", {
      items: [ana, makeMember({ added_at: "2026-12-21T10:00:00Z", name: "Luis", user_id: 12 })],
    });
    api.on("GET /spaces/spc_fam/invites", { items: [ended(approved, { result: "granted" })] });
    expect(await screen.findByText("Luis ya está en Familia", {}, { timeout: 7_000 })).toBeInTheDocument();
    expect(button("Invitar a otra persona")).toBeInTheDocument();
  }, 10_000);
});

describe("InviteDialog, once it is over", () => {
  const luis = { name: "Luis", user_id: 12 };
  const approved = makeInvite({ approved: luis, state: "approved" });

  it("says that a member has their access back, not that they arrived", async () => {
    const keys = { safety_emojis: tenEmojis, sign_pub: "key_a", user_id: 9 };
    const request = makeRequest({ is_contact: null, name: "Carlos", user_id: 9 });
    const asked = makeInvite({ readmissions: [keys], requests: [request] });
    const api = routeSpaces({
      "GET /spaces/spc_fam/invites": { items: [asked] },
      "POST /spaces/spc_fam/invites/inv_1/approve": () => {
        const over = ended(
          { ...asked, approved: { name: "Carlos", user_id: 9 } },
          { readmission: true, result: "granted" },
        );
        api.on("GET /spaces/spc_fam/invites", { items: [over] });
        return asked;
      },
    });
    render(<InviteDialog invite={asked} onClose={vi.fn()} space={owned} />);
    fireEvent.click(await screen.findByRole("button", { name: "Coinciden" }));
    fireEvent.click(button("Devolver acceso"));
    expect(await screen.findByText("Carlos recuperó el acceso a Familia")).toBeInTheDocument();
    expect(screen.queryByText("Carlos ya está en Familia")).not.toBeInTheDocument();
  });

  it.each([
    [
      { result: "expired" as const },
      "Luis no llegó a entrar",
      "Se acabó el plazo de la invitación. Normalmente podrás enviarle otra.",
    ],
    [{ result: "cancelled" as const }, "Se canceló el acceso de Luis", /^Si su Bento todavía no había respondido/],
    [{ result: "keys_changed" as const }, "Luis no llegó a entrar", /cambiaste tus dispositivos/],
    [{ result: "ended" as const }, "Luis no llegó a entrar", /terminó en otro de tus dispositivos/],
    [{ result: "granted" as const, user_id: 30 }, "Luis no llegó a entrar", /^Con esa invitación entró Marta/],
    [{ result: "member_gone" as const }, "Luis ya no está en Familia", /no puede volver a Familia/],
  ])(
    "explains %o",
    async (outcome, title, body) => {
      const api = routeSpaces({ "GET /spaces/spc_fam/invites": { items: [approved] } });
      render(<InviteDialog invite={approved} onClose={vi.fn()} space={owned} />);
      expect(await screen.findByText("Dando acceso a Luis…")).toBeInTheDocument();
      const winner = outcome.result === "granted" ? { name: "Marta", user_id: 30 } : luis;
      api.on("GET /spaces/spc_fam/invites", { items: [ended({ ...approved, approved: winner }, outcome)] });
      act(() => void document.dispatchEvent(new Event("visibilitychange")));
      expect(await screen.findByText(title, {}, { timeout: 7_000 })).toBeInTheDocument();
      expect(screen.getByText(body)).toBeInTheDocument();
      expect(screen.queryByText(/ya está en Familia/)).not.toBeInTheDocument();
    },
    10_000,
  );

  it("does not promise another invitation when the time ran out for somebody else", async () => {
    const api = routeSpaces({ "GET /spaces/spc_fam/invites": { items: [approved] } });
    render(<InviteDialog invite={approved} onClose={vi.fn()} space={owned} />);
    expect(await screen.findByText("Dando acceso a Luis…")).toBeInTheDocument();
    const marta = { ...approved, approved: { name: "Marta", user_id: 30 } };
    api.on("GET /spaces/spc_fam/invites", { items: [ended(marta, { result: "expired" })] });
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
    expect(await screen.findByText("Luis no llegó a entrar", {}, { timeout: 7_000 })).toBeInTheDocument();
    expect(screen.getByText(/Si ya había respondido, esa cuenta de Telegram no podrá entrar/)).toBeInTheDocument();
    expect(screen.queryByText(/Normalmente/)).not.toBeInTheDocument();
  }, 10_000);

  it("says why an invitation nobody used is closed", async () => {
    const over = ended(makeInvite({ requests: [makeRequest()] }), { result: "expired" });
    routeSpaces({ "GET /spaces/spc_fam/invites": { items: [over] } });
    render(<InviteDialog invite={makeInvite()} onClose={vi.fn()} space={owned} />);
    expect(await screen.findByText("Esta invitación ya no está abierta")).toBeInTheDocument();
    expect(
      screen.getByText("Se acabó el plazo de la invitación. Puedes crear otra cuando quieras."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Admitir" })).not.toBeInTheDocument();
  });
});

describe("Ajustes › Espacios", () => {
  function open(routes: Record<string, unknown>) {
    const api = routeSpaces(routes);
    const onNavigate = vi.fn();
    render(
      <>
        <SpacesSection onNavigate={onNavigate} />
        <ToastViewport />
      </>,
    );
    return { api, onNavigate };
  }

  it("opens the people of a space", async () => {
    const { onNavigate } = open({});
    fireEvent.click(await screen.findByRole("button", { name: /^Abrir Personas y ajustes de Familia/ }));
    expect(onNavigate).toHaveBeenCalledWith("/spaces/spc_fam/people");
  });

  it("cancels a pending request and says what happened to another", async () => {
    const declined = makeJoin({
      error: { code: "space_invite_revoked", details: {}, message: "" },
      id: "join_2",
      space: { color: "shu", name: "Viaje" },
      space_id: "spc_trip",
      state: "rejected",
    });
    const { api } = open({
      "DELETE /spaces/joins/join_1": makeJoin({ state: "cancelled" }),
      "GET /spaces/joins": { items: [makeJoin(), declined] },
    });
    expect(await screen.findByText(/Luis no te admitió o cerró esta invitación/)).toBeInTheDocument();
    fireEvent.click(button("Cancelar la solicitud para entrar en Club de lectura"));
    api.on("GET /spaces/joins", { items: [] });
    fireEvent.click(button("Cancelar solicitud"));
    await waitFor(() => expect(screen.queryByText("Club de lectura")).not.toBeInTheDocument());
    expect(api.callsTo("DELETE /spaces/joins/join_1")).toHaveLength(1);
  });

  it("puts a request under way before creating a space", async () => {
    open({ "GET /spaces": onlyPersonal, "GET /spaces/joins": { items: [makeJoin()] } });
    const cancel = await screen.findByRole("button", { name: "Cancelar la solicitud para entrar en Club de lectura" });
    expect(screen.queryByRole("heading", { name: "Todavía no compartes ningún espacio" })).not.toBeInTheDocument();
    const create = button("Crear un espacio compartido");
    expect(cancel.compareDocumentPosition(create) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(create).not.toHaveClass("bg-accent");
  });

  it("says that the organizer has to compare the emojis with someone who was already in", async () => {
    open({
      "GET /spaces": onlyPersonal,
      "GET /spaces/joins": { items: [makeJoin({ readmission: true, state: "joining" })] },
    });
    expect(
      await screen.findByText(/Esperando a que Luis compare los emojis y te devuelva el acceso/),
    ).toBeInTheDocument();
  });

  it("takes an ended space off the list, or says why not yet", async () => {
    const removed = makeSpace({ id: "spc_old", name: "Oficina", state: "removed" });
    const { api } = open({
      "GET /spaces": { ...onlyPersonal, items: [personalSpace, removed] },
      "POST /spaces/spc_old/dismiss": () => {
        throw new FakeHttpError(409, "space_sync_pending", { reason: "cleanup" });
      },
    });
    const understood = await screen.findByRole("button", { name: "Ana te quitó de Oficina. Entendido" });
    fireEvent.click(understood);
    expect(await screen.findByText(/todavía está borrando lo que había de Oficina/)).toBeInTheDocument();
    api.on("POST /spaces/spc_old/dismiss", { dismissed: true });
    api.on("GET /spaces", onlyPersonal);
    fireEvent.click(understood);
    await waitFor(() => expect(understood).not.toBeInTheDocument());
    expect(screen.getByRole("heading", { name: "Todavía no compartes ningún espacio" })).toBeInTheDocument();
  });

  it("creates one, invites from here and opens it at the end", async () => {
    const { api, onNavigate } = open({
      "GET /spaces": onlyPersonal,
      "POST /spaces": () => {
        api.on("GET /spaces", { ...onlyPersonal, items: [personalSpace, owned] });
        return owned;
      },
      "POST /spaces/spc_fam/invites": makeInvite(),
    });
    fireEvent.click(await screen.findByRole("button", { name: "Crear un espacio compartido" }));
    fireEvent.click(button("Crear espacio"));
    expect(await screen.findByRole("button", { name: "Copiar enlace" })).toBeInTheDocument();
    expect(onNavigate).not.toHaveBeenCalled();
    fireEvent.click(screen.getAllByRole("button", { name: "Cerrar" })[0]);
    expect(onNavigate).toHaveBeenCalledWith("/spaces/spc_fam/photos");
  });

  it("counts the requests in the limit, and keeps a dialog open while it works", async () => {
    let answer: (join: unknown) => void = () => undefined;
    open({
      "DELETE /spaces/joins/join_1": () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
      "GET /spaces": { ...onlyPersonal, can_create: false, items: [personalSpace, owned], limit: 2 },
      "GET /spaces/joins": { items: [makeJoin()] },
    });
    expect(await screen.findByText(/Entre tus espacios y tus solicitudes ya llegas a 2/)).toBeInTheDocument();
    fireEvent.click(button("Cancelar la solicitud para entrar en Club de lectura"));
    fireEvent.click(button("Cancelar solicitud"));
    expect(button("Seguir esperando")).toBeDisabled();
    await waitFor(() => expect(screen.getByText("Un momento…")).toHaveFocus());
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    await act(async () => answer(makeJoin({ state: "cancelled" })));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  });

  it("explains why another one cannot be created", async () => {
    const full = { ...onlyPersonal, can_create: false, items: [personalSpace, owned], limit: 1 };
    open({ "GET /spaces": full });
    expect(await screen.findByText("Puedes tener hasta 1 espacios compartidos.")).toBeInTheDocument();
    expect(button("Crear un espacio compartido")).toBeDisabled();
  });
});
