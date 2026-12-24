import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SpaceJoinPreview } from "../../api/spaces";
import { InvitationNote } from "../../features/spaces/join/InvitationNote";
import { InvitePage } from "../../features/spaces/join/InvitePage";
import { FakeHttpError, installMemoryStorage } from "../core/testkit";
import { makeJoin, makeSpace, personalSpace } from "./fixtures";
import { routeSpaces, secretLink, tenEmojis } from "./peopleKit";

const makePreview = (overrides: Partial<SpaceJoinPreview> = {}): SpaceJoinPreview => ({
  already_member: false,
  can_join: true,
  expires_at: "2026-12-27T10:00:00Z",
  owner: { name: "Ana" },
  reason: null,
  space: { color: "shu", name: "Familia" },
  space_id: "spc_fam",
  ...overrides,
});
const makeFamilyJoin = (overrides = {}) =>
  makeJoin({ owner: { name: "Ana" }, space: { color: "shu", name: "Familia" }, space_id: "spc_fam", ...overrides });
const button = (name: RegExp | string) => screen.getByRole("button", { name });

function open(
  routes: Record<string, unknown> = {},
  props: { link?: string | null; locked?: boolean; member?: boolean } = {},
) {
  const api = routeSpaces({ "POST /spaces/joins/preview": makePreview(), ...routes }, [personalSpace]);
  const handlers = { onBack: vi.fn(), onOpenSpace: vi.fn(), onSetUp: vi.fn() };
  render(<InvitePage link={secretLink} member {...props} {...handlers} />);
  return { api, ...handlers };
}

beforeEach(() => installMemoryStorage());
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("InvitePage", () => {
  it("says who invites, asks to join and waits, without leaving the link anywhere", async () => {
    const logs = [vi.spyOn(console, "log"), vi.spyOn(console, "warn"), vi.spyOn(console, "error")];
    const { api, onBack } = open({
      "GET /spaces/joins/join_1": makeFamilyJoin({ safety_emojis: tenEmojis }),
      "POST /spaces/joins": makeFamilyJoin({ safety_emojis: tenEmojis }),
    });
    const title = await screen.findByRole("heading", { level: 1, name: "Ana te invita a Familia" });
    expect(title).toHaveFocus();
    expect(api.callsTo("POST /spaces/joins")).toHaveLength(0);
    fireEvent.click(button("Pedir entrar"));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Esperando a que te admitan en Familia" }),
    ).toBeInTheDocument();
    expect(api.callsTo("POST /spaces/joins")[0].body).toEqual({ link: secretLink });
    expect(within(screen.getByRole("list", { name: "Emojis de seguridad" })).getByText("Pulpo")).toBeInTheDocument();
    fireEvent.click(button("Volver a Bento"));
    expect(onBack).toHaveBeenCalled();
    expect(document.body.innerHTML).not.toContain("secreto");
    expect(window.location.href).not.toContain("secreto");
    expect(window.localStorage).toHaveLength(0);
    expect(JSON.stringify(logs.flatMap((log) => log.mock.calls))).not.toContain("secreto");
  });

  it("opens the space as soon as it is on this device", async () => {
    const { onOpenSpace } = open({
      "GET /spaces": { can_create: true, enabled: true, items: [personalSpace, makeSpace()], limit: 4 },
      "GET /spaces/joins/join_1": makeFamilyJoin({ state: "bootstrapping" }),
      "POST /spaces/joins": makeFamilyJoin({ state: "joining" }),
    });
    fireEvent.click(await screen.findByRole("button", { name: "Pedir entrar" }));
    await waitFor(() => expect(onOpenSpace).toHaveBeenCalledWith("spc_fam"));
    expect(onOpenSpace).toHaveBeenCalledOnce();
  });

  it("sets Bento up first for someone new", async () => {
    const preview = makePreview({ can_join: false, reason: "vault_not_ready" });
    const { onSetUp } = open({ "POST /spaces/joins/preview": preview }, { member: false });
    expect(await screen.findByText(/Para unirte necesitas conectar tu Telegram/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Pedir entrar" })).not.toBeInTheDocument();
    fireEvent.click(button("Conectar mi Telegram"));
    expect(onSetUp).toHaveBeenCalled();
  });

  it("asks to unlock the cloud when it is closed on this device", async () => {
    const preview = makePreview({ can_join: false, reason: "vault_not_ready" });
    const { onSetUp } = open({ "POST /spaces/joins/preview": preview }, { locked: true, member: false });
    expect(await screen.findByText(/primero desbloquea tu nube/)).toBeInTheDocument();
    expect(screen.queryByText(/conectar tu Telegram/)).not.toBeInTheDocument();
    fireEvent.click(button("Desbloquear mi nube"));
    expect(onSetUp).toHaveBeenCalled();
  });

  it("suggests cancelling a request when they fill the limit", async () => {
    open({
      "GET /spaces/joins": { items: [makeJoin()] },
      "POST /spaces/joins/preview": makePreview({ can_join: false, reason: "limit" }),
    });
    expect(await screen.findByText(/cancela antes una solicitud en Ajustes › Espacios/)).toBeInTheDocument();
  });

  it("says what to do about a closed invitation without threatening", async () => {
    const closed = makeFamilyJoin({
      error: { code: "space_invite_revoked", details: {}, message: "" },
      state: "rejected",
    });
    open({ "GET /spaces/joins/join_1": closed, "POST /spaces/joins": makeFamilyJoin() });
    fireEvent.click(await screen.findByRole("button", { name: "Pedir entrar" }));
    expect(await screen.findByText(/Si crees que es un error, pídele otra/)).toBeInTheDocument();
    expect(screen.queryByText(/no podrá/)).not.toBeInTheDocument();
  });

  it.each([
    [
      { reason: "expired" as const },
      "Esta invitación caducó. Pídele a Ana una nueva.",
      "La invitación a Familia caducó",
    ],
    [{ reason: "limit" as const }, /Ya tienes 4 espacios compartidos/, "Ana te invita a Familia"],
    [
      { reason: "former_member" as const },
      /ya estuvo en este espacio y no puede volver a entrar/,
      "No puedes volver a entrar en Familia",
    ],
    [{ reason: "own_space" as const }, /Esta invitación es tuya/, "Tu invitación a Familia"],
    [{ already_member: true, reason: "own_space" as const }, /Esta invitación es tuya/, "Tu invitación a Familia"],
  ])("explains %o", async (overrides, text, title) => {
    open({ "POST /spaces/joins/preview": makePreview({ can_join: false, ...overrides }) });
    expect(await screen.findByText(text)).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 1, name: title })).toBeInTheDocument();
    // What is inside is only promised with an invitation that still can be used.
    expect(screen.queryAllByText(/Verás lo que hay/)).toHaveLength(overrides.reason === "limit" ? 1 : 0);
    expect(screen.queryByRole("button", { name: "Pedir entrar" })).not.toBeInTheDocument();
  });

  it("offers the space to someone who is already in it", async () => {
    const { onOpenSpace } = open({
      "GET /spaces": { can_create: true, enabled: true, items: [personalSpace, makeSpace()], limit: 4 },
      "POST /spaces/joins/preview": makePreview({ already_member: true, can_join: false }),
    });
    expect(await screen.findByText("Ya estás en este espacio.")).toBeInTheDocument();
    fireEvent.click(await screen.findByRole("button", { name: "Abrir Familia" }));
    expect(onOpenSpace).toHaveBeenCalledWith("spc_fam");
  });

  it("opens the space of the invitation, not another with its name", async () => {
    const twin = makeSpace({ id: "spc_other" });
    const renamed = makeSpace({ name: "Casa" });
    const { onOpenSpace } = open({
      "GET /spaces": { can_create: true, enabled: true, items: [personalSpace, twin, renamed], limit: 4 },
      "POST /spaces/joins/preview": makePreview({ already_member: true, can_join: false }),
    });
    fireEvent.click(await screen.findByRole("button", { name: "Abrir Casa" }));
    expect(onOpenSpace).toHaveBeenCalledWith("spc_fam");
  });

  it("offers a newer invitation instead of the request that waits with an old one", async () => {
    const old = makeFamilyJoin({ expires_at: "2026-12-22T10:00:00Z" });
    const twin = makeFamilyJoin({ id: "join_2", space_id: "spc_other" });
    const { api } = open({
      "GET /spaces/joins": { items: [twin, old] },
      "GET /spaces/joins/join_3": makeFamilyJoin({ id: "join_3" }),
      "POST /spaces/joins": makeFamilyJoin({ id: "join_3" }),
    });
    fireEvent.click(await screen.findByRole("button", { name: "Pedir entrar" }));
    expect(await screen.findByRole("heading", { name: "Esperando a que te admitan en Familia" })).toBeInTheDocument();
    expect(api.callsTo("POST /spaces/joins")).toHaveLength(1);
  });

  it("goes on with a request that was accepted while its invitation lasts", async () => {
    const joining = makeFamilyJoin({ expires_at: "2998-01-01T00:00:00Z", state: "joining" });
    open({
      "GET /spaces/joins": { items: [joining] },
      "GET /spaces/joins/join_1": joining,
      "POST /spaces/joins/preview": makePreview({ expires_at: "2999-01-01T00:00:00Z" }),
    });
    expect(await screen.findByRole("heading", { name: "Ya te admitieron en Familia" })).toBeInTheDocument();
  });

  it("offers a newer invitation when the one that was accepted ran out of time", async () => {
    const joining = makeFamilyJoin({ expires_at: "2020-01-01T00:00:00Z", state: "joining" });
    open({ "GET /spaces/joins": { items: [joining] }, "GET /spaces/joins/join_1": joining });
    expect(await screen.findByRole("button", { name: "Pedir entrar" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Ya te admitieron en Familia" })).not.toBeInTheDocument();
  });

  it("still shows an accepted request whose time ran out when its own link is opened", async () => {
    const joining = makeFamilyJoin({ expires_at: "2020-01-01T00:00:00Z", state: "joining" });
    open({
      "GET /spaces/joins": { items: [joining] },
      "GET /spaces/joins/join_1": joining,
      "POST /spaces/joins/preview": makePreview({
        can_join: false,
        expires_at: "2020-01-01T00:00:00Z",
        reason: "expired",
      }),
    });
    expect(await screen.findByRole("heading", { name: "Ya te admitieron en Familia" })).toBeInTheDocument();
  });

  it("says that a link was already used", async () => {
    open({
      "POST /spaces/joins": () => {
        throw new FakeHttpError(410, "space_invite_revoked");
      },
    });
    fireEvent.click(await screen.findByRole("button", { name: "Pedir entrar" }));
    expect(await screen.findByText(/ya se usó o se canceló. Pídele a Ana una nueva/)).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 1, name: "La invitación a Familia ya no sirve" })).toBeInTheDocument();
    expect(screen.queryByText(/Verás lo que hay/)).not.toBeInTheDocument();
  });

  it("shows the emojis to compare to someone who was already in the space", async () => {
    const again = makeFamilyJoin({ readmission: true, safety_emojis: tenEmojis, state: "joining" });
    const { onBack } = open({ "GET /spaces/joins/join_1": again, "POST /spaces/joins": again });
    fireEvent.click(await screen.findByRole("button", { name: "Pedir entrar" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "Esperando a que Ana te devuelva el acceso" }),
    ).toBeInTheDocument();
    expect(screen.getByText(/Compara estos emojis con Ana, en persona o por llamada/)).toBeInTheDocument();
    expect(within(screen.getByRole("list", { name: "Emojis de seguridad" })).getAllByRole("listitem")).toHaveLength(10);
    expect(screen.queryByText(/Ya te admitieron/)).not.toBeInTheDocument();
    fireEvent.click(button("Volver a Bento"));
    expect(onBack).toHaveBeenCalled();
  });

  it("finds the request under way, cancels it and can ask again with the same one", async () => {
    const waiting = makeFamilyJoin();
    const cancelled = makeFamilyJoin({ state: "cancelled" });
    const { api } = open({
      "DELETE /spaces/joins/join_1": cancelled,
      "GET /spaces/joins": { items: [waiting] },
      "GET /spaces/joins/join_1": waiting,
      "POST /spaces/joins": waiting,
    });
    fireEvent.click(await screen.findByRole("button", { name: "Cancelar solicitud" }));
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Cancelar solicitud" }));
    expect(await screen.findByText(/Cancelaste tu solicitud/)).toBeInTheDocument();
    expect(api.callsTo("POST /spaces/joins")).toHaveLength(0);
    fireEvent.click(button("Pedir entrar otra vez"));
    expect(await screen.findByRole("heading", { name: "Esperando a que te admitan en Familia" })).toBeInTheDocument();
  });

  it("tells when the request ended without the space", async () => {
    const stale = makeFamilyJoin({
      error: { code: "space_invite_stale", details: {}, message: "" },
      state: "failed",
    });
    open({ "GET /spaces/joins/join_1": stale, "POST /spaces/joins": makeFamilyJoin() });
    fireEvent.click(await screen.findByRole("button", { name: "Pedir entrar" }));
    expect(await screen.findByRole("heading", { name: "No pudiste entrar en Familia" })).toBeInTheDocument();
    expect(screen.getByText(/El espacio cambió después de crearse esta invitación/)).toBeInTheDocument();
  });

  it("takes a pasted link when the page has none", async () => {
    const { api } = open({}, { link: null });
    const field = screen.getByRole("textbox", { name: "O pega aquí el enlace" });
    fireEvent.change(field, { target: { value: "https://bento.example/" } });
    fireEvent.click(button("Ver invitación"));
    expect(screen.getByText(/El enlace está incompleto/)).toBeInTheDocument();
    fireEvent.change(field, { target: { value: `Entra aquí: ${secretLink} ` } });
    fireEvent.click(button("Ver invitación"));
    expect(await screen.findByRole("heading", { name: "Ana te invita a Familia" })).toBeInTheDocument();
    expect(api.callsTo("POST /spaces/joins/preview")[0].body).toEqual({ link: "bento://invite?v=1&d=secreto" });
  });

  it("tries again when the invitation could not be read", async () => {
    const { api } = open({
      "POST /spaces/joins/preview": () => {
        throw new FakeHttpError(500, "internal_error");
      },
    });
    const retry = await screen.findByRole("button", { name: "Reintentar" });
    api.on("POST /spaces/joins/preview", makePreview());
    fireEvent.click(retry);
    expect(await screen.findByRole("heading", { name: "Ana te invita a Familia" })).toBeInTheDocument();
  });
});

describe("InvitationNote", () => {
  it("goes from generic to the names", async () => {
    let answer: (preview: SpaceJoinPreview) => void = () => undefined;
    routeSpaces({
      "POST /spaces/joins/preview": () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    });
    render(<InvitationNote link={secretLink} />);
    expect(screen.getByRole("status")).toHaveTextContent("Te invitaron a un espacio compartido");
    await act(async () => answer(makePreview()));
    await waitFor(() => expect(screen.getByRole("status")).toHaveTextContent("Ana te invita a Familia"));
  });
});
