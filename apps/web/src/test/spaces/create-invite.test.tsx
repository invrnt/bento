import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { clearToasts, ToastViewport } from "../../components/Toast";
import { SpacesSection } from "../../features/settings/spaces/SpacesSection";
import { CreateSpaceDialog } from "../../features/spaces/create/CreateSpaceDialog";
import { InviteDialog } from "../../features/spaces/people/InviteDialog";
import { FakeHttpError, installMemoryStorage, sequence } from "../core/testkit";
import { makeJoin, makeSpace, personalSpace } from "./fixtures";
import { ana, makeInvite, makeMember, makeRequest, owned, routeSpaces, secretLink, tenEmojis } from "./peopleKit";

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
    expect(api.callsTo("POST /spaces")[0].body).toEqual({ color: "green", name: "Familia" });
    expect(await screen.findByRole("img", { name: "Código para entrar a Familia" })).toBeInTheDocument();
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

  it("does not create a second space when the first answer was lost", async () => {
    const { api, props } = open({
      "POST /spaces": () => {
        throw new FakeHttpError(503, "storage_unavailable");
      },
      "POST /spaces/spc_fam/invites": makeInvite(),
    });
    await waitFor(() => expect(api.callsTo("GET /spaces/joins")).not.toHaveLength(0));
    fireEvent.click(button("Crear espacio"));
    expect(await screen.findByText(/No llegó la confirmación de que Familia está listo/)).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Nombre" })).toBeDisabled();

    fireEvent.click(button("Reintentar"));
    expect(await screen.findByText("Comprobando si Familia ya se creó…")).toBeInTheDocument();
    await waitFor(() => expect(api.callsTo("GET /spaces").length).toBeGreaterThan(1));
    // It was not there at the first look: the engine finishes it a moment later.
    api.on("GET /spaces", { ...onlyPersonal, items: [personalSpace, owned] });
    await waitFor(() => expect(props.onCreated).toHaveBeenCalledOnce(), { timeout: 4_000 });
    expect(api.callsTo("POST /spaces")).toHaveLength(1);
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

    api.on("GET /spaces/spc_fam/invites", { items: [] });
    api.on("GET /spaces/spc_fam/members", {
      items: [ana, makeMember({ added_at: "2026-12-21T10:00:00Z", name: "Luis", user_id: 12 })],
    });
    expect(await screen.findByText("Luis ya está en Familia", {}, { timeout: 7_000 })).toBeInTheDocument();
    expect(button("Invitar a otra persona")).toBeInTheDocument();
  }, 10_000);
});

describe("InviteDialog, giving access back", () => {
  it("does not say that a member arrived when the invitation is over", async () => {
    const keys = { safety_emojis: tenEmojis, sign_pub: "key_a", user_id: 9 };
    const request = makeRequest({ is_contact: false, name: "Carlos", user_id: 9 });
    const expires_at = "2099-01-10T10:00:00Z";
    const asked = makeInvite({ expires_at, readmissions: [keys], requests: [request] });
    const api = routeSpaces({
      "GET /spaces/spc_fam/invites": { items: [asked] },
      "POST /spaces/spc_fam/invites/inv_1/approve": () => {
        api.on("GET /spaces/spc_fam/invites", { items: [] });
        return asked;
      },
    });
    render(<InviteDialog invite={asked} onClose={vi.fn()} space={owned} />);
    fireEvent.click(await screen.findByRole("button", { name: "Coinciden" }));
    fireEvent.click(button("Devolver acceso"));
    expect(await screen.findByText("La invitación de Carlos terminó")).toBeInTheDocument();
    expect(screen.queryByText("Carlos ya está en Familia")).not.toBeInTheDocument();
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
    fireEvent.click(button("Cancelar la solicitud para entrar a Club de lectura"));
    api.on("GET /spaces/joins", { items: [] });
    fireEvent.click(button("Cancelar solicitud"));
    await waitFor(() => expect(screen.queryByText("Club de lectura")).not.toBeInTheDocument());
    expect(api.callsTo("DELETE /spaces/joins/join_1")).toHaveLength(1);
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
    fireEvent.click(button("Cancelar la solicitud para entrar a Club de lectura"));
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
