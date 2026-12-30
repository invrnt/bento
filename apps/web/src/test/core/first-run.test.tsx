import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AccountStatus } from "../../api/account";
import type { VaultStatus } from "../../api/vault";
import { FirstRun } from "../../features/onboarding/FirstRun";
import {
  FakeHttpError,
  fakeApi,
  installBridge,
  installMemoryStorage,
  qrMatrix,
  recoveryCode,
  removeBridge,
  sequence,
} from "./testkit";

vi.hoisted(() => Object.defineProperty(navigator, "language", { configurable: true, value: "es-ES" }));

const account = { display_name: "Ana", phone_masked: "+57 ••• ••• 12", premium: false, user_id: 7, username: "ana" };
const status = (overrides: Partial<AccountStatus> = {}): AccountStatus => ({
  account: null,
  error: null,
  password_hint: null,
  qr: null,
  qr_expires_at: null,
  qr_url: null,
  step: "signed_out",
  ...overrides,
});
const authorized = status({ account, step: "authorized" });
const vault = (overrides: Partial<VaultStatus> = {}): VaultStatus => ({
  created_at: "2026-10-31T10:00:00Z",
  devices_count: 1,
  other_vaults: 0,
  reason: null,
  recovery_kit_saved: false,
  recovery_kit_stale: false,
  state: "ready",
  usage: { bytes: 0, files: 0 },
  vault_id: "vlt_1",
  ...overrides,
});

function setup(routes: Record<string, unknown> = {}, reconnect?: "session_closed" | "device_removed") {
  const api = fakeApi({
    "GET /account": sequence(status(), status({ qr: qrMatrix, step: "qr_pending" }), authorized),
    "GET /vault": vault({ state: "no_vault" }),
    "POST /account/login/qr": status({ qr: qrMatrix, qr_url: "tg://login?token=abc", step: "qr_pending" }),
    "POST /vault": { recovery_code: recoveryCode, vault: vault() },
    "POST /vault/recovery-code/confirm": vault({ recovery_kit_saved: true }),
    ...routes,
  });
  const handlers = { onExistingVault: vi.fn(), onFinish: vi.fn(), onJoin: vi.fn(), onLocalOnly: vi.fn() };
  render(
    <FirstRun client={api.client} loginPollIntervalMs={10} qrRefreshMs={60_000} reconnect={reconnect} {...handlers} />,
  );
  return { api, ...handlers };
}

beforeEach(() => {
  installMemoryStorage();
});

afterEach(() => {
  cleanup();
  removeBridge();
});

describe("first run", () => {
  it("signs in with the QR, creates the vault, confirms the kit and finishes without proposing folders", async () => {
    const bridge = installBridge();
    let releaseVault: () => void = () => undefined;
    const { api, onFinish } = setup({
      "POST /vault": () =>
        new Promise((resolve) => (releaseVault = () => resolve({ recovery_code: recoveryCode, vault: vault() }))),
    });

    expect(screen.getByRole("heading", { name: "Tus fotos y archivos, en orden y privados." })).toBeInTheDocument();
    expect(screen.getByText(/no está afiliado a Telegram/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Empezar con respaldo/ }));

    expect(screen.getByRole("heading", { name: "Conecta tu Telegram" })).toHaveFocus();
    expect(
      await screen.findByRole("img", { name: "Código QR para vincular tu cuenta de Telegram" }),
    ).toBeInTheDocument();
    expect(screen.getByText("Ve a Ajustes › Dispositivos › Vincular dispositivo de escritorio.")).toBeInTheDocument();

    expect(await screen.findByRole("heading", { name: "Creando tu nube" })).toBeInTheDocument();
    expect(await screen.findByText("Conectado como Ana")).toBeInTheDocument();
    releaseVault();

    expect(await screen.findByRole("heading", { name: "Guarda tu kit de recuperación" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "Elige qué respaldar" })).not.toBeInTheDocument();
    expect(api.callsTo("GET /backup/suggestions")).toHaveLength(0);
    expect(api.callsTo("POST /backup/sources")).toHaveLength(0);
    const groups = within(screen.getByTestId("recovery-code"));
    expect(groups.getByText("K7QM")).toBeInTheDocument();
    expect(groups.getByText("R2KD")).toBeInTheDocument();

    // Confirming hides the code and asks for all of it back.
    fireEvent.click(screen.getByRole("button", { name: "Ya lo guardé" }));
    expect(screen.queryByTestId("recovery-code")).not.toBeInTheDocument();
    const typed = screen.getByLabelText("Código de recuperación");
    fireEvent.change(typed, { target: { value: recoveryCode.replace("K7QM", "K7QN") } });
    fireEvent.click(screen.getByRole("button", { name: "Confirmar" }));
    expect(await screen.findByText("El grupo 1 no coincide con el de tu kit. Revísalo.")).toBeInTheDocument();
    expect(api.callsTo("POST /vault/recovery-code/confirm")).toHaveLength(0);

    fireEvent.click(screen.getByRole("button", { name: "Ver el código otra vez" }));
    expect(within(screen.getByTestId("recovery-code")).getByText("R2KD")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Ya lo guardé" }));
    fireEvent.change(screen.getByLabelText("Código de recuperación"), {
      target: { value: recoveryCode.toLowerCase().replaceAll("-", " ") },
    });
    fireEvent.click(screen.getByRole("button", { name: "Confirmar" }));
    expect(await screen.findByRole("heading", { name: "Todo listo" })).toBeInTheDocument();
    expect(api.callsTo("POST /vault/recovery-code/confirm")[0].body).toEqual({ recovery_code: recoveryCode });
    await waitFor(() => expect(bridge.preferences.set).toHaveBeenCalledWith({ launchAtLogin: true }));

    fireEvent.click(screen.getByRole("button", { name: "Abrir mi biblioteca" }));
    expect(onFinish).toHaveBeenCalledOnce();
  });

  it("refreshes the Telegram QR by itself while waiting", async () => {
    const api = fakeApi({
      "GET /account": status({ qr: qrMatrix, step: "qr_pending" }),
      "POST /account/login/qr": status({ qr: qrMatrix, step: "qr_pending" }),
    });
    render(
      <FirstRun
        client={api.client}
        initialStep="telegram"
        loginPollIntervalMs={1000}
        onExistingVault={vi.fn()}
        onFinish={vi.fn()}
        onJoin={vi.fn()}
        onLocalOnly={vi.fn()}
        qrRefreshMs={20}
      />,
    );
    await screen.findByRole("img", { name: "Código QR para vincular tu cuenta de Telegram" });
    await waitFor(() => expect(api.callsTo("POST /account/login/qr").length).toBeGreaterThanOrEqual(2));
    expect(screen.getByText("El código se renueva solo")).toBeInTheDocument();
  });

  it("signs in by phone with a code and the two-step password", async () => {
    const { api } = setup({
      "GET /account": status(),
      "POST /account/login/code": status({ password_hint: "gato", step: "password_required" }),
      "POST /account/login/password": authorized,
      "POST /account/login/phone": status({ step: "code_required" }),
    });

    fireEvent.click(screen.getByRole("button", { name: /Empezar con respaldo/ }));
    await screen.findByRole("img", { name: "Código QR para vincular tu cuenta de Telegram" });
    fireEvent.click(screen.getByRole("button", { name: "Usar mi número de teléfono" }));

    fireEvent.change(screen.getByLabelText("Número de teléfono"), { target: { value: "+57 300 123 4567" } });
    fireEvent.click(screen.getByRole("button", { name: "Enviar código" }));
    const code = await screen.findByLabelText("Código de Telegram");
    fireEvent.change(code, { target: { value: "12345" } });
    fireEvent.click(screen.getByRole("button", { name: "Continuar" }));

    expect(await screen.findByText("Pista: gato")).toBeInTheDocument();
    fireEvent.change(screen.getByLabelText("Contraseña de verificación en dos pasos"), {
      target: { value: "secreta" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Iniciar sesión" }));

    expect(await screen.findByRole("heading", { name: "Guarda tu kit de recuperación" })).toBeInTheDocument();
    expect(api.callsTo("POST /account/login/phone")[0].body).toEqual({ phone: "+573001234567" });
    expect(api.callsTo("POST /account/login/code")[0].body).toEqual({ code: "12345" });
    expect(api.callsTo("POST /account/login/password")[0].body).toEqual({ password: "secreta" });
  });

  it("explains a Telegram flood wait with a countdown and blocks retries", async () => {
    setup({
      "GET /account": status(),
      "POST /account/login/phone": () => {
        throw new FakeHttpError(429, "telegram_flood_wait", { retry_after_seconds: 240 });
      },
    });
    fireEvent.click(screen.getByRole("button", { name: /Empezar con respaldo/ }));
    await screen.findByRole("img", { name: "Código QR para vincular tu cuenta de Telegram" });
    fireEvent.click(screen.getByRole("button", { name: "Usar mi número de teléfono" }));
    fireEvent.change(screen.getByLabelText("Número de teléfono"), { target: { value: "+57 300 123 4567" } });
    fireEvent.click(screen.getByRole("button", { name: "Enviar código" }));

    expect(await screen.findByText("Telegram pidió esperar")).toBeInTheDocument();
    expect(screen.getByText(/esperar 4 min; podrás intentarlo otra vez en [34]:\d\d/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Enviar código" })).toBeDisabled();
  });

  it("shows human errors for a wrong code", async () => {
    setup({
      "GET /account": status({ step: "code_required" }),
      "POST /account/login/code": () => {
        throw new FakeHttpError(400, "telegram_code_invalid");
      },
    });
    fireEvent.click(screen.getByRole("button", { name: /Empezar con respaldo/ }));
    fireEvent.change(await screen.findByLabelText("Código de Telegram"), { target: { value: "99999" } });
    fireEvent.click(screen.getByRole("button", { name: "Continuar" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "El código no es correcto. Revísalo e inténtalo otra vez.",
    );
  });

  it("keeps Bento on this device only through the settings API", async () => {
    const { api, onLocalOnly } = setup({
      "GET /settings/values": {
        revision: 4,
        values: {
          storage_backend: { apply_mode: "restart_services", locked: false, source: "saved", value: "telegram" },
        },
      },
      "PATCH /settings/values": {
        restart_plan: { affected_keys: [], mode: "live", services: [] },
        revision: 5,
        values: {},
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "Probar sin cuenta" }));
    await waitFor(() => expect(onLocalOnly).toHaveBeenCalledOnce());
    expect(api.callsTo("PATCH /settings/values")[0].body).toEqual({
      revision: 4,
      values: { storage_backend: "local" },
    });
    expect(window.localStorage.getItem("bento:local-mode")).toBe("1");
  });

  it("hands over to the join flow when the account already has a vault", async () => {
    const { api, onExistingVault, onJoin } = setup({
      "GET /account": authorized,
      "GET /vault": vault({ state: "locked" }),
    });
    fireEvent.click(screen.getByRole("button", { name: "Ya uso Bento en otro dispositivo" }));
    expect(onJoin).toHaveBeenCalledOnce();
    fireEvent.click(screen.getByRole("button", { name: /Empezar con respaldo/ }));
    await waitFor(() => expect(onExistingVault).toHaveBeenCalledOnce());
    expect(api.callsTo("POST /vault")).toHaveLength(0);
  });

  it("offers to reconnect instead of the welcome when this device lost its Telegram session", async () => {
    const { api, onExistingVault } = setup(
      { "GET /account": authorized, "GET /vault": vault({ state: "locked" }) },
      "session_closed",
    );
    expect(screen.getByRole("heading", { name: "Tu sesión de Telegram se cerró en este equipo" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Empezar con respaldo/ })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Conectar Telegram" }));
    await waitFor(() => expect(onExistingVault).toHaveBeenCalledOnce());
    expect(api.callsTo("POST /vault")).toHaveLength(0);
  });

  it("explains a removal when the removed device is also signed out", () => {
    setup({}, "device_removed");
    expect(screen.getByRole("heading", { name: "Este equipo se quitó de tu nube" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Usar solo en este equipo" })).toBeInTheDocument();
  });

  it("lets the person save the kit later", async () => {
    setup({ "GET /account": authorized });
    fireEvent.click(screen.getByRole("button", { name: /Empezar con respaldo/ }));
    fireEvent.click(await screen.findByRole("button", { name: "Más tarde" }));
    expect(await screen.findByRole("heading", { name: "Todo listo" })).toBeInTheDocument();
  });
});
