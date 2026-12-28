import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { AccountStatus } from "../../api/account";
import type { Pairing } from "../../api/pairing";
import type { VaultStatus } from "../../api/vault";
import { JoinScreen } from "../../features/pairing/JoinScreen";
import { JoinRoute } from "../../routes/join";
import { FakeHttpError, fakeApi, qrMatrix, recoveryCode, sequence } from "./testkit";

vi.hoisted(() => Object.defineProperty(navigator, "language", { configurable: true, value: "es-ES" }));

const pairing = (overrides: Partial<Pairing> = {}): Pairing => ({
  code: null,
  error: null,
  expires_at: new Date(Date.now() + 600_000).toISOString(),
  host_approved: false,
  via_phone: false,
  id: "pair_1",
  link: null,
  number: null,
  number_entry: false,
  peer: null,
  qr: null,
  role: "guest",
  sas: null,
  state: "waiting",
  telegram_qr: null,
  transport: "relay",
  vault: null,
  web_link: null,
  ...overrides,
});
const sas = ["🐙", "🌵", "🎈", "🚀"];
const authorized: AccountStatus = {
  account: { display_name: "Ana", phone_masked: null, premium: false, user_id: 7, username: "ana" },
  error: null,
  password_hint: null,
  qr: null,
  qr_expires_at: null,
  qr_url: null,
  step: "authorized",
};
const vault = (state: VaultStatus["state"]): VaultStatus => ({
  created_at: null,
  devices_count: 2,
  other_vaults: 0,
  reason: null,
  recovery_kit_saved: true,
  recovery_kit_stale: false,
  state,
  usage: { bytes: 0, files: 0 },
  vault_id: "vlt_1",
});

afterEach(cleanup);

function renderJoin(routes: Record<string, unknown>, props: Partial<Parameters<typeof JoinScreen>[0]> = {}) {
  const api = fakeApi(routes);
  const onDone = vi.fn();
  render(
    <JoinScreen
      client={api.client}
      loginPollIntervalMs={10}
      onDone={onDone}
      pollIntervalMs={10}
      qrRefreshMs={60_000}
      {...props}
    />,
  );
  return { api, onDone };
}

describe("joining from a new device", () => {
  it("joins with a code, shows the emojis while the host approves and downloads the library", async () => {
    const { api, onDone } = renderJoin({
      "GET /pairing/pair_1": sequence(
        pairing({ sas, state: "awaiting_approval" }),
        pairing({ sas, state: "awaiting_approval" }),
        pairing({ state: "completed" }),
      ),
      "GET /sync/status": sequence(
        {
          bootstrap: { done: 1240, total: 3000 },
          error: null,
          last_pull_at: null,
          last_push_at: null,
          pending_ops: 0,
          state: "bootstrapping",
          waiting_until: null,
        },
        {
          bootstrap: { done: 1240, total: 3000 },
          error: null,
          last_pull_at: null,
          last_push_at: null,
          pending_ops: 0,
          state: "bootstrapping",
          waiting_until: null,
        },
        {
          bootstrap: { done: 3000, total: 3000 },
          error: null,
          last_pull_at: null,
          last_push_at: null,
          pending_ops: 0,
          state: "idle",
          waiting_until: null,
        },
      ),
      "POST /pairing/join": pairing(),
    });

    const field = screen.getByLabelText("Código de emparejamiento");
    const submit = screen.getByRole("button", { name: "Unirme" });
    fireEvent.change(field, { target: { value: "k7q2mxr9t4w" } });
    expect(field).toHaveValue("K7Q2-MXR9-T4W");
    expect(submit).toBeDisabled();
    fireEvent.change(field, { target: { value: "bento://join?v=1&c=K7Q2-MXR9-T4WA" } });
    expect(field).toHaveValue("K7Q2-MXR9-T4WA");
    fireEvent.click(submit);

    expect(await screen.findByRole("heading", { name: "Confirma en tu otro dispositivo" })).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Emojis de verificación: 🐙 🌵 🎈 🚀" })).toBeInTheDocument();
    expect(api.callsTo("POST /pairing/join")[0].body).toEqual({ code: "K7Q2-MXR9-T4WA" });

    expect(await screen.findByRole("heading", { name: "Descargando tu biblioteca…" })).toBeInTheDocument();
    expect(await screen.findByText("1.240 de 3.000")).toBeInTheDocument();
    expect(await screen.findByRole("heading", { name: "Tu biblioteca está lista" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Abrir mi biblioteca" }));
    expect(onDone).toHaveBeenCalledOnce();
  });

  it("explains a wrong code right on the field", async () => {
    renderJoin({
      "POST /pairing/join": () => {
        throw new FakeHttpError(400, "pairing_code_invalid");
      },
    });
    fireEvent.change(screen.getByLabelText("Código de emparejamiento"), { target: { value: "K7Q2-MXR9-T4WA" } });
    fireEvent.click(screen.getByRole("button", { name: "Unirme" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("El código no coincide.");
    expect(screen.getByLabelText("Código de emparejamiento")).toHaveAttribute("aria-invalid", "true");
  });

  it("shows a failed key confirmation with a next step", async () => {
    renderJoin({
      "GET /pairing/pair_1": pairing({ error: { code: "pairing_confirm_failed", message: "" }, state: "failed" }),
      "POST /pairing/join": pairing(),
    });
    fireEvent.change(screen.getByLabelText("Código de emparejamiento"), { target: { value: "K7Q2-MXR9-T4WA" } });
    fireEvent.click(screen.getByRole("button", { name: "Unirme" }));
    expect(await screen.findByRole("heading", { name: "No se pudo conectar" })).toBeInTheDocument();
    expect(screen.getByText(/El código no coincide/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Probar otra vez" }));
    expect(await screen.findByLabelText("Código de emparejamiento")).toBeInTheDocument();
  });

  it("shows its own Telegram QR when the host could not sign it in", async () => {
    renderJoin({
      "GET /pairing/pair_1": pairing({ sas, state: "needs_telegram_login", telegram_qr: qrMatrix }),
      "POST /pairing/join": pairing({ state: "connected" }),
    });
    fireEvent.change(screen.getByLabelText("Código de emparejamiento"), { target: { value: "K7Q2-MXR9-T4WA" } });
    fireEvent.click(screen.getByRole("button", { name: "Unirme" }));
    expect(await screen.findByRole("heading", { name: "Inicia sesión en Telegram" })).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Código QR para vincular tu cuenta de Telegram" })).toBeInTheDocument();
  });

  it("offers the Telegram fallback when the relay is unavailable, then asks other devices for access", async () => {
    const { api } = renderJoin({
      "GET /account": authorized,
      "GET /pairing/pair_2": pairing({ id: "pair_2", transport: "telegram" }),
      "GET /vault": vault("locked"),
      "POST /pairing/join": () => {
        throw new FakeHttpError(503, "relay_unavailable");
      },
      "POST /pairing/request": pairing({ id: "pair_2", transport: "telegram" }),
    });
    fireEvent.change(screen.getByLabelText("Código de emparejamiento"), { target: { value: "K7Q2-MXR9-T4WA" } });
    fireEvent.click(screen.getByRole("button", { name: "Unirme" }));
    expect(await screen.findByText(/No pudimos usar el servicio de emparejamiento/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Iniciar sesión en Telegram" }));

    expect(await screen.findByRole("heading", { name: "Tu nube ya existe en esta cuenta" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Pedir acceso a mis otros dispositivos/ }));
    expect(await screen.findByRole("heading", { name: "Esperando a tus otros dispositivos" })).toBeInTheDocument();
    expect(api.callsTo("POST /pairing/request")).toHaveLength(1);
  });

  it("asks this device to confirm the emojis before it accepts access through Telegram", async () => {
    const vaultInfo = { created_at: "2025-03-12T09:30:00Z", devices_count: 3 };
    const fallback = (overrides: Partial<Pairing> = {}) =>
      pairing({ id: "pair_3", transport: "telegram", vault: vaultInfo, ...overrides });
    const { api, onDone } = renderJoin(
      {
        "GET /account": authorized,
        "GET /pairing/pair_3": sequence(fallback({ sas, state: "awaiting_approval" })),
        "GET /sync/status": {
          bootstrap: null,
          error: null,
          last_pull_at: null,
          last_push_at: null,
          pending_ops: 0,
          state: "idle",
          waiting_until: null,
        },
        "GET /vault": vault("locked"),
        "POST /pairing/pair_3/confirm": fallback({ sas, state: "approving" }),
        "POST /pairing/request": fallback(),
      },
      { initialStep: "choose" },
    );
    fireEvent.click(await screen.findByRole("button", { name: /Pedir acceso a mis otros dispositivos/ }));

    expect(
      await screen.findByRole("heading", { name: "¿Ves los mismos emojis en tu otro dispositivo?" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Emojis de verificación: 🐙 🌵 🎈 🚀" })).toBeInTheDocument();
    const summary = screen.getByRole("group", { name: "Nube a la que se unirá este equipo" });
    expect(summary).toHaveTextContent("Creada el 12 de marzo de 2025");
    expect(summary).toHaveTextContent("3 dispositivos");
    expect(api.callsTo("POST /pairing/pair_3/confirm")).toHaveLength(0);

    api.on(
      "GET /pairing/pair_3",
      sequence(
        fallback({ sas, state: "approving" }),
        fallback({ sas, state: "approving" }),
        fallback({ state: "completed" }),
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: "Coinciden" }));
    await waitFor(() => expect(api.callsTo("POST /pairing/pair_3/confirm")).toHaveLength(1));
    expect(await screen.findByText("Esperando el acceso…")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Coinciden" })).not.toBeInTheDocument();

    expect(await screen.findByRole("heading", { name: "Tu biblioteca está lista" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Abrir mi biblioteca" }));
    expect(onDone).toHaveBeenCalledOnce();
  });

  it("signs in with the phone number: its devices get the request and the number is typed there", async () => {
    const phoneSync = {
      bootstrap: null,
      error: null,
      last_pull_at: null,
      last_push_at: null,
      pending_ops: 0,
      state: "idle",
      waiting_until: null,
    };
    const viaPhone = (overrides: Partial<Pairing> = {}) =>
      pairing({ code: "K7Q2-MXR9-T4WA", id: "pair_m", qr: qrMatrix, via_phone: true, ...overrides });
    const { api, onDone } = renderJoin(
      {
        "GET /pairing/pair_m": viaPhone(),
        "GET /sync/status": phoneSync,
        "POST /pairing/phone": viaPhone(),
      },
      { initialStep: "code" },
    );
    fireEvent.click(screen.getByRole("button", { name: /Entrar con mi teléfono/ }));
    const field = await screen.findByLabelText("Número de teléfono");
    const submit = screen.getByRole("button", { name: "Continuar" });
    fireEvent.change(field, { target: { value: "+57 30" } });
    expect(submit).toBeDisabled();
    fireEvent.change(field, { target: { value: "+57 300 123 4567" } });
    fireEvent.click(submit);

    expect(await screen.findByRole("heading", { name: "Abre Bento en tu teléfono" })).toBeInTheDocument();
    expect(api.callsTo("POST /pairing/phone")[0]?.body).toEqual({ phone: "+57 300 123 4567" });
    // No notification? The same request also takes the phone's scanner.
    expect(screen.getByText("Mostrar un código QR en su lugar")).toBeInTheDocument();
    expect(screen.getByText("K7Q2-MXR9-T4WA")).toBeInTheDocument();

    api.on("GET /pairing/pair_m", viaPhone({ number: 47, state: "awaiting_approval" }));
    expect(
      await screen.findByRole("heading", { name: "Escribe este número en tu otro dispositivo" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Número para confirmar: 47" })).toHaveTextContent("47");

    api.on(
      "GET /pairing/pair_m",
      sequence(viaPhone({ number: 47, state: "approving" }), viaPhone({ state: "completed" })),
    );
    expect(await screen.findByRole("heading", { name: "Tu biblioteca está lista" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Abrir mi biblioteca" }));
    expect(onDone).toHaveBeenCalledOnce();
  });

  it("falls back to connecting Telegram when the phone mailbox cannot be reached", async () => {
    const { api } = renderJoin(
      {
        "GET /account": authorized,
        "GET /pairing/pair_p": pairing({ id: "pair_p", transport: "telegram" }),
        "GET /vault": vault("locked"),
        "POST /pairing/phone": () => {
          throw new FakeHttpError(503, "pairing_relay_unavailable");
        },
        "POST /pairing/request": pairing({ id: "pair_p", transport: "telegram" }),
      },
      { initialStep: "code" },
    );
    fireEvent.click(screen.getByRole("button", { name: /Entrar con mi teléfono/ }));
    fireEvent.change(await screen.findByLabelText("Número de teléfono"), { target: { value: "+57 300 123 4567" } });
    fireEvent.click(screen.getByRole("button", { name: "Continuar" }));
    // Telegram is already connected here, so the request goes over the Sync channel right away.
    await waitFor(() => expect(api.callsTo("POST /pairing/request")).toHaveLength(1));
    expect(api.callsTo("POST /pairing/phone")).toHaveLength(1);
  });

  it("explains that a different Telegram account answered", async () => {
    const { api } = renderJoin(
      {
        "GET /pairing/pair_m": pairing({
          error: { code: "pairing_phone_mismatch", message: "x" },
          id: "pair_m",
          state: "failed",
          via_phone: true,
        }),
        "POST /pairing/phone": pairing({ id: "pair_m", via_phone: true }),
      },
      { initialStep: "code" },
    );
    fireEvent.click(screen.getByRole("button", { name: /Entrar con mi teléfono/ }));
    fireEvent.change(await screen.findByLabelText("Número de teléfono"), { target: { value: "+57 300 123 4567" } });
    fireEvent.click(screen.getByRole("button", { name: "Continuar" }));
    expect(await screen.findByText(/no es la del número que escribiste/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Probar otra vez" }));
    expect(await screen.findByLabelText("Número de teléfono")).toBeInTheDocument();
    expect(api.callsTo("POST /pairing/phone")).toHaveLength(1);
  });

  it("approves from the phone: connects Telegram, asks by itself and shows the number to type", async () => {
    const fallback = (overrides: Partial<Pairing> = {}) =>
      pairing({ id: "pair_p", sas, transport: "telegram", vault: null, ...overrides });
    const { api, onDone } = renderJoin(
      {
        "GET /account": authorized,
        "GET /pairing/pair_p": fallback({ number: 47, state: "awaiting_approval" }),
        "GET /sync/status": {
          bootstrap: null,
          error: null,
          last_pull_at: null,
          last_push_at: null,
          pending_ops: 0,
          state: "idle",
          waiting_until: null,
        },
        "GET /vault": vault("locked"),
        "POST /pairing/pair_p/confirm": fallback({ number: 47, state: "approving" }),
        "POST /pairing/request": fallback({ sas: null }),
      },
      { initialStep: "code" },
    );
    fireEvent.click(screen.getByRole("button", { name: /Entrar con mi teléfono/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Conectar Telegram en su lugar" }));

    // Telegram is already connected: the request goes out without another choice.
    expect(
      await screen.findByRole("heading", { name: "Escribe este número en tu otro dispositivo" }),
    ).toBeInTheDocument();
    expect(api.callsTo("POST /pairing/request")).toHaveLength(1);
    expect(screen.getByRole("img", { name: "Número para confirmar: 47" })).toHaveTextContent("47");
    expect(screen.queryByRole("button", { name: "Sí, fui yo" })).not.toBeInTheDocument();
    expect(api.callsTo("POST /pairing/pair_p/confirm")).toHaveLength(0);

    // The other device approved: confirm here that it was this person.
    api.on("GET /pairing/pair_p", fallback({ host_approved: true, number: 47, state: "awaiting_approval" }));
    expect(await screen.findByRole("heading", { name: "¿Fuiste tú?" })).toBeInTheDocument();
    expect(screen.getByText(/Confirma solo si acabas de escribir 47 allí/)).toBeInTheDocument();
    api.on(
      "GET /pairing/pair_p",
      sequence(fallback({ number: 47, state: "approving" }), fallback({ state: "completed" })),
    );
    fireEvent.click(screen.getByRole("button", { name: "Sí, fui yo" }));
    await waitFor(() => expect(api.callsTo("POST /pairing/pair_p/confirm")).toHaveLength(1));
    expect(await screen.findByRole("heading", { name: "Tu biblioteca está lista" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Abrir mi biblioteca" }));
    expect(onDone).toHaveBeenCalledOnce();
  });

  it("refuses an approval that the person did not make", async () => {
    const fallback = (overrides: Partial<Pairing> = {}) =>
      pairing({ id: "pair_x", number: 47, sas, state: "awaiting_approval", transport: "telegram", ...overrides });
    const { api } = renderJoin(
      {
        "DELETE /pairing/pair_x": fallback({ number: null, sas: null, state: "cancelled" }),
        "GET /account": authorized,
        "GET /pairing/pair_x": fallback({ host_approved: true }),
        "GET /vault": vault("locked"),
        "POST /pairing/request": fallback(),
      },
      { initialStep: "choose" },
    );
    fireEvent.click(await screen.findByRole("button", { name: /Pedir acceso a mis otros dispositivos/ }));
    fireEvent.click(await screen.findByRole("button", { name: "No fui yo" }));
    expect(await screen.findByRole("heading", { name: "No se añadió este equipo" })).toBeInTheDocument();
    await waitFor(() => expect(api.callsTo("DELETE /pairing/pair_x")).toHaveLength(1));
    expect(api.callsTo("POST /pairing/pair_x/confirm")).toHaveLength(0);
  });

  it("still lets an older device confirm with emojis", async () => {
    const fallback = (overrides: Partial<Pairing> = {}) =>
      pairing({ id: "pair_o", number: 47, sas, state: "awaiting_approval", transport: "telegram", ...overrides });
    const { api } = renderJoin(
      {
        "GET /account": authorized,
        "GET /pairing/pair_o": fallback(),
        "GET /vault": vault("locked"),
        "POST /pairing/pair_o/confirm": fallback({ state: "approving" }),
        "POST /pairing/request": fallback(),
      },
      { initialStep: "choose" },
    );
    fireEvent.click(await screen.findByRole("button", { name: /Pedir acceso a mis otros dispositivos/ }));
    fireEvent.click(await screen.findByText("¿Tu otro dispositivo muestra emojis?"));
    expect(screen.getByRole("img", { name: "Emojis de verificación: 🐙 🌵 🎈 🚀" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Coinciden" }));
    await waitFor(() => expect(api.callsTo("POST /pairing/pair_o/confirm")).toHaveLength(1));
  });

  it("stops without accepting anything when the emojis do not match", async () => {
    const fallback = (overrides: Partial<Pairing> = {}) =>
      pairing({ id: "pair_4", sas, state: "awaiting_approval", transport: "telegram", ...overrides });
    const { api } = renderJoin(
      {
        "DELETE /pairing/pair_4": fallback({ sas: null, state: "cancelled" }),
        "GET /account": authorized,
        "GET /pairing/pair_4": fallback(),
        "GET /vault": vault("locked"),
        "POST /pairing/request": fallback(),
      },
      { initialStep: "choose" },
    );
    fireEvent.click(await screen.findByRole("button", { name: /Pedir acceso a mis otros dispositivos/ }));
    expect(screen.queryByRole("group", { name: "Nube a la que se unirá este equipo" })).not.toBeInTheDocument();
    fireEvent.click(await screen.findByRole("button", { name: "No coinciden" }));

    expect(await screen.findByRole("heading", { name: "No se añadió este equipo" })).toBeInTheDocument();
    await waitFor(() => expect(api.callsTo("DELETE /pairing/pair_4")).toHaveLength(1));
    expect(api.callsTo("POST /pairing/pair_4/confirm")).toHaveLength(0);
    fireEvent.click(screen.getByRole("button", { name: "Probar otra vez" }));
    expect(await screen.findByRole("heading", { name: "Tu nube ya existe en esta cuenta" })).toBeInTheDocument();
  });

  it("explains why it cannot ask for access when the account has several clouds", async () => {
    renderJoin(
      {
        "POST /pairing/request": () => {
          throw new FakeHttpError(409, "pairing_vault_ambiguous");
        },
      },
      { initialStep: "choose" },
    );
    fireEvent.click(await screen.findByRole("button", { name: /Pedir acceso a mis otros dispositivos/ }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Tu cuenta de Telegram tiene varias nubes de Bento");
  });

  it("does not ask relay guests to confirm: the code already authenticates the other device", async () => {
    renderJoin({
      "GET /pairing/pair_1": pairing({ sas, state: "awaiting_approval" }),
      "POST /pairing/join": pairing(),
    });
    fireEvent.change(screen.getByLabelText("Código de emparejamiento"), { target: { value: "K7Q2-MXR9-T4WA" } });
    fireEvent.click(screen.getByRole("button", { name: "Unirme" }));
    expect(await screen.findByRole("heading", { name: "Confirma en tu otro dispositivo" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Coinciden" })).not.toBeInTheDocument();
  });

  it("unlocks with the recovery kit when there is no other device", async () => {
    const { api } = renderJoin({
      "GET /account": authorized,
      "GET /sync/status": {
        bootstrap: null,
        error: null,
        last_pull_at: null,
        last_push_at: null,
        pending_ops: 0,
        state: "idle",
        waiting_until: null,
      },
      "GET /vault": vault("locked"),
      "POST /vault/unlock": sequence(new FakeHttpError(400, "recovery_code_invalid"), vault("bootstrapping")),
    });
    fireEvent.click(screen.getByRole("button", { name: "No tengo el otro dispositivo" }));
    fireEvent.click(await screen.findByRole("button", { name: /Usar mi kit de recuperación/ }));

    const field = screen.getByLabelText("Código de recuperación");
    fireEvent.change(field, { target: { value: recoveryCode.toLowerCase().replaceAll("-", "") } });
    expect(field).toHaveValue(recoveryCode);
    fireEvent.click(screen.getByRole("button", { name: "Desbloquear" }));
    expect(await screen.findByText("Ese código no abre esta nube. Revísalo e inténtalo otra vez.")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Desbloquear" }));
    expect(await screen.findByRole("heading", { name: "Tu biblioteca está lista" })).toBeInTheDocument();
    expect(api.callsTo("POST /vault/unlock")[1].body).toEqual({ recovery_code: recoveryCode });
  });

  it("offers to create a cloud when the account has none", async () => {
    const onCreateVault = vi.fn();
    renderJoin({ "GET /account": authorized, "GET /vault": vault("no_vault") }, { onCreateVault });
    fireEvent.click(screen.getByRole("button", { name: "No tengo el otro dispositivo" }));
    fireEvent.click(await screen.findByRole("button", { name: "Crear mi nube" }));
    expect(onCreateVault).toHaveBeenCalledOnce();
  });

  it("explains a removal and offers to join again or to use the recovery kit", () => {
    const onLocalOnly = vi.fn();
    renderJoin({}, { initialStep: "removed", onLocalOnly });
    expect(screen.getByRole("heading", { name: "Este equipo se quitó de tu nube" })).toBeInTheDocument();
    expect(screen.getByText(/no se borró nada/)).toBeInTheDocument();
    expect(screen.getByText(/Bento lo añadirá como un dispositivo nuevo/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Volver a unir este equipo" }));
    expect(screen.getByRole("heading", { name: "Conecta este equipo a tu nube" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Atrás" }));
    expect(screen.getByRole("heading", { name: "Este equipo se quitó de tu nube" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Usar mi kit de recuperación" }));
    expect(screen.getByRole("heading", { name: "Escribe tu código de recuperación" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Atrás" }));
    expect(screen.getByRole("heading", { name: "Este equipo se quitó de tu nube" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Usar solo en este equipo" }));
    expect(onLocalOnly).toHaveBeenCalledOnce();
  });

  it("unlocks a removed device with the recovery kit", async () => {
    const { api } = renderJoin(
      {
        "GET /sync/status": {
          bootstrap: null,
          error: null,
          last_pull_at: null,
          last_push_at: null,
          pending_ops: 0,
          state: "idle",
          waiting_until: null,
        },
        "POST /vault/unlock": vault("bootstrapping"),
      },
      { initialStep: "removed" },
    );
    fireEvent.click(screen.getByRole("button", { name: "Usar mi kit de recuperación" }));
    fireEvent.change(screen.getByLabelText("Código de recuperación"), { target: { value: recoveryCode } });
    fireEvent.click(screen.getByRole("button", { name: "Desbloquear" }));
    expect(await screen.findByRole("heading", { name: "Tu biblioteca está lista" })).toBeInTheDocument();
    expect(api.callsTo("POST /vault/unlock")[0].body).toEqual({ recovery_code: recoveryCode });
  });

  it("calmly explains when this device is already part of the cloud", () => {
    renderJoin({}, { alreadyMember: true });
    expect(screen.getByRole("heading", { name: "Este equipo ya está en tu nube" })).toBeInTheDocument();
  });

  it("cancels an ongoing pairing when the person goes back", async () => {
    const { api } = renderJoin({
      "DELETE /pairing/pair_1": pairing({ state: "cancelled" }),
      "GET /pairing/pair_1": pairing(),
      "POST /pairing/join": pairing(),
    });
    fireEvent.change(screen.getByLabelText("Código de emparejamiento"), { target: { value: "K7Q2-MXR9-T4WA" } });
    fireEvent.click(screen.getByRole("button", { name: "Unirme" }));
    fireEvent.click(await screen.findByRole("button", { name: "Cancelar" }));
    await waitFor(() => expect(api.callsTo("DELETE /pairing/pair_1")).toHaveLength(1));
    expect(await screen.findByLabelText("Código de emparejamiento")).toBeInTheDocument();
  });
});

describe("showing a code for the phone to scan", () => {
  const shown = (overrides: Partial<Pairing> = {}) =>
    pairing({ code: "K7Q2-MXR9-T4WA", link: "bento://add?v=1&c=K7Q2-MXR9-T4WA", qr: qrMatrix, ...overrides });

  it("shows the QR, the code and the steps, then the emojis once the phone joins", async () => {
    const { api } = renderJoin({
      "GET /pairing/pair_1": shown(),
      "POST /pairing/show-code": shown(),
    });
    fireEvent.click(screen.getByRole("button", { name: /Escanear desde mi móvil/ }));

    expect(await screen.findByRole("heading", { name: "Escanea este código con tu móvil" })).toBeInTheDocument();
    expect(
      await screen.findByRole("img", { name: "Código QR para añadir este equipo desde tu móvil" }),
    ).toBeInTheDocument();
    expect(screen.getByTestId("show-code")).toHaveTextContent("K7Q2-MXR9-T4WA");
    expect(screen.getByText("Abre Bento en tu móvil.")).toBeInTheDocument();
    expect(screen.getByText("Ve a Ajustes › Dispositivos › Añadir dispositivo.")).toBeInTheDocument();
    expect(screen.getByText("Toca «Escanear código del otro equipo» y apunta a esta pantalla.")).toBeInTheDocument();
    expect(screen.getByText(/Caduca en (10:00|9:\d\d)/)).toBeInTheDocument();

    api.on("GET /pairing/pair_1", pairing({ sas, state: "awaiting_approval" }));
    expect(await screen.findByRole("heading", { name: "Confirma en tu otro dispositivo" })).toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Emojis de verificación: 🐙 🌵 🎈 🚀" })).toBeInTheDocument();
    expect(screen.queryByTestId("show-code")).not.toBeInTheDocument();
    expect(api.callsTo("POST /pairing/show-code")).toHaveLength(1);
  });

  it("opens on the QR by default on desktop (initialStep show)", async () => {
    const { api } = renderJoin(
      { "GET /pairing/pair_1": shown(), "POST /pairing/show-code": shown() },
      { initialStep: "show" },
    );
    expect(await screen.findByTestId("show-code")).toHaveTextContent("K7Q2-MXR9-T4WA");
    expect(api.callsTo("POST /pairing/show-code")).toHaveLength(1);
  });

  it("a prefilled code opens the code field instead of the QR", async () => {
    const { api } = renderJoin({}, { initialCode: "K7Q2-MXR9-T4WA", initialStep: "show" });
    expect(await screen.findByLabelText("Código de emparejamiento")).toHaveValue("K7Q2-MXR9-T4WA");
    expect(api.callsTo("POST /pairing/show-code")).toHaveLength(0);
  });

  it("cancels the shown code and goes back to typing one", async () => {
    const { api } = renderJoin({
      "DELETE /pairing/pair_1": pairing({ state: "cancelled" }),
      "GET /pairing/pair_1": shown(),
      "POST /pairing/show-code": shown(),
    });
    fireEvent.click(screen.getByRole("button", { name: /Escanear desde mi móvil/ }));
    await screen.findByTestId("show-code");
    fireEvent.click(screen.getByRole("button", { name: "Escribir un código" }));

    await waitFor(() => expect(api.callsTo("DELETE /pairing/pair_1")).toHaveLength(1));
    expect(await screen.findByLabelText("Código de emparejamiento")).toBeInTheDocument();
  });

  it("generates a new code when retrying after a failure", async () => {
    const { api } = renderJoin({
      "GET /pairing/pair_1": pairing({ error: { code: "pairing_confirm_failed", message: "" }, state: "failed" }),
      "GET /pairing/pair_2": shown({ id: "pair_2" }),
      "POST /pairing/show-code": sequence(shown(), shown({ id: "pair_2" })),
    });
    fireEvent.click(screen.getByRole("button", { name: /Escanear desde mi móvil/ }));
    expect(await screen.findByRole("heading", { name: "No se pudo conectar" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Probar otra vez" }));

    expect(await screen.findByRole("heading", { name: "Escanea este código con tu móvil" })).toBeInTheDocument();
    await waitFor(() => expect(api.callsTo("POST /pairing/show-code")).toHaveLength(2));
    expect(await screen.findByTestId("show-code")).toHaveTextContent("K7Q2-MXR9-T4WA");
  });

  it("offers the Telegram fallback when the relay cannot show codes", async () => {
    renderJoin({
      "GET /account": authorized,
      "GET /vault": vault("locked"),
      "POST /pairing/show-code": () => {
        throw new FakeHttpError(503, "pairing_relay_unavailable", { reason: "relay_outdated" });
      },
    });
    fireEvent.click(screen.getByRole("button", { name: /Escanear desde mi móvil/ }));
    expect(await screen.findByRole("alert")).toHaveTextContent("No pudimos usar el servicio de emparejamiento");
    fireEvent.click(screen.getByRole("button", { name: "Iniciar sesión en Telegram" }));
    expect(await screen.findByRole("heading", { name: "Tu nube ya existe en esta cuenta" })).toBeInTheDocument();
  });
});

describe("join route", () => {
  it("prefills the code from /join?c=… and #v=1&c=… links", () => {
    const onDone = vi.fn();
    const { unmount } = render(<JoinRoute hash="" onDone={onDone} search="?c=k7q2mxr9t4wa" />);
    expect(screen.getByLabelText("Código de emparejamiento")).toHaveValue("K7Q2-MXR9-T4WA");
    unmount();
    render(<JoinRoute hash="#v=1&c=AB12-CD34-EF56" onDone={onDone} search="" />);
    expect(screen.getByLabelText("Código de emparejamiento")).toHaveValue("AB12-CD34-EF56");
  });
});
