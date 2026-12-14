import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { apiClient } from "../api/client";
import type { VaultStatus } from "../api/vault";
import { fakeApi, installBridge, installMemoryStorage, removeBridge } from "../test/core/testkit";
import { App } from "./App";

const vault = (state: VaultStatus["state"]): VaultStatus => ({
  created_at: null,
  devices_count: 1,
  other_vaults: 0,
  reason: null,
  recovery_kit_saved: true,
  recovery_kit_stale: false,
  state,
  usage: { bytes: 0, files: 0 },
  vault_id: "vlt_1",
});

/** Routes every typed client call through an in-memory API (the default client captured `fetch` at import). */
function routeApi(routes: Record<string, unknown>) {
  const api = fakeApi(routes);
  vi.spyOn(apiClient, "request").mockImplementation((path, options) => api.client.request(path, options));
  return api;
}

beforeEach(() => {
  installMemoryStorage();
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  removeBridge();
  window.history.pushState({}, "", "/");
});

describe("App", () => {
  it("redirects the root route to photos and renders the shell", async () => {
    window.localStorage.setItem("bento:gate", "app");
    window.history.pushState({}, "", "/");

    render(<App />);

    await waitFor(() => expect(window.location.pathname).toBe("/photos"));
    expect(await screen.findByRole("navigation", { name: "Navegación principal" })).toBeInTheDocument();
    expect(screen.getByRole("searchbox", { name: "Buscar en Fotos" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Fotos" })).toBeInTheDocument();
  });

  it("navigates between placeholder routes without a full reload", async () => {
    window.localStorage.setItem("bento:gate", "app");
    window.history.pushState({}, "", "/photos");

    render(<App />);
    fireEvent.click(await screen.findByRole("link", { name: "Drive" }));

    expect(window.location.pathname).toBe("/drive");
    expect(screen.getByRole("heading", { name: "Drive" })).toBeInTheDocument();
  });

  it("focuses global search with the keyboard shortcut", async () => {
    window.localStorage.setItem("bento:gate", "app");
    window.history.pushState({}, "", "/drive");

    render(<App />);
    const search = await screen.findByRole("searchbox", { name: "Búsqueda global" });
    fireEvent.keyDown(document, { ctrlKey: true, key: "k" });

    expect(search).toHaveFocus();
  });

  it("submits global search to the results page, which keeps the query in the one search box", async () => {
    window.localStorage.setItem("bento:gate", "app");
    window.history.pushState({}, "", "/drive");

    render(<App />);
    const search = await screen.findByRole("searchbox", { name: "Búsqueda global" });

    fireEvent.change(search, { target: { value: "factura" } });
    fireEvent.submit(search.closest("form")!);

    expect(window.location.pathname).toBe("/search");
    expect(window.location.search).toBe("?q=factura");
    expect(screen.getByRole("heading", { name: "Resultados de «factura»" })).toBeInTheDocument();
    expect(screen.getAllByRole("searchbox")).toHaveLength(1);
    expect(screen.getByRole("searchbox", { name: "Búsqueda global" })).toHaveValue("factura");
  });

  it("searches the Photos grid from Photos, and goes back to the timeline when the search is cleared", async () => {
    window.localStorage.setItem("bento:gate", "app");
    window.history.pushState({}, "", "/photos");

    render(<App />);
    const search = await screen.findByRole("searchbox", { name: "Buscar en Fotos" });

    fireEvent.change(search, { target: { value: "playa" } });
    fireEvent.submit(search.closest("form")!);

    expect(window.location.pathname).toBe("/photos");
    expect(window.location.search).toBe("?q=playa");
    expect(screen.getByRole("heading", { name: "Resultados de «playa»" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Borrar búsqueda" }));

    expect(window.location.pathname).toBe("/photos");
    expect(window.location.search).toBe("");
    expect(screen.queryByRole("heading", { name: "Resultados de «playa»" })).not.toBeInTheDocument();
  });
});

describe("first-run gate", () => {
  it("shows the welcome for a signed-out device", async () => {
    routeApi({ "GET /vault": vault("signed_out") });
    window.history.pushState({}, "", "/photos");
    render(<App />);
    expect(
      await screen.findByRole("heading", { name: "Tu nube privada, sin límite de espacio, guardada en tu Telegram." }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("navigation", { name: "Navegación principal" })).not.toBeInTheDocument();
  });

  it("opens the library when local mode was chosen", async () => {
    window.localStorage.setItem("bento:local-mode", "1");
    routeApi({ "GET /vault": vault("signed_out") });
    window.history.pushState({}, "", "/photos");
    render(<App />);
    expect(await screen.findByRole("navigation", { name: "Navegación principal" })).toBeInTheDocument();
  });

  it("offers the join or recovery choice when this device is locked", async () => {
    routeApi({ "GET /vault": vault("locked") });
    window.history.pushState({}, "", "/photos");
    render(<App />);
    expect(await screen.findByRole("heading", { name: "Tu nube ya existe en esta cuenta" })).toBeInTheDocument();
  });

  it("explains calmly when another device removed this one", async () => {
    routeApi({ "GET /vault": { ...vault("locked"), reason: "device_removed" } });
    window.history.pushState({}, "", "/photos");
    render(<App />);
    expect(await screen.findByRole("heading", { name: "Este equipo se quitó de tu nube" })).toBeInTheDocument();
    expect(screen.getByText(/Tu biblioteca local sigue en este equipo/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Volver a unir este equipo" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Usar mi kit de recuperación" })).toBeInTheDocument();
    expect(screen.queryByRole("navigation", { name: "Navegación principal" })).not.toBeInTheDocument();
  });

  it("goes from the welcome to the join screen, which opens on the QR for the phone", async () => {
    const shown = {
      code: "K7Q2-MXR9-T4WA",
      error: null,
      expires_at: new Date(Date.now() + 600_000).toISOString(),
      id: "pair_1",
      link: "bento://add?v=1&c=K7Q2-MXR9-T4WA",
      peer: null,
      qr: null,
      role: "guest",
      sas: null,
      state: "waiting",
      telegram_qr: null,
      transport: "relay",
      vault: null,
      web_link: null,
    };
    routeApi({ "GET /pairing/pair_1": shown, "GET /vault": vault("no_vault"), "POST /pairing/show-code": shown });
    render(<App />);
    fireEvent.click(await screen.findByRole("button", { name: "Ya uso Bento en otro dispositivo" }));
    expect(window.location.pathname).toBe("/join");
    expect(await screen.findByRole("heading", { name: "Escanea este código con tu móvil" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Escribir un código" }));
    expect(await screen.findByRole("heading", { name: "Conecta este equipo a tu nube" })).toBeInTheDocument();
  });

  it("opens desktop join links on the join screen with the code filled in", async () => {
    let emit: (link: unknown) => void = () => undefined;
    const bridge = installBridge({
      onDeepLink: vi.fn((listener) => {
        emit = listener;
        return vi.fn();
      }),
    });
    routeApi({ "GET /vault": vault("signed_out") });
    render(<App />);
    await screen.findByRole("button", { name: "Empezar" });
    expect(bridge.onDeepLink).toHaveBeenCalled();

    act(() => emit({ code: "K7Q2-MXR9-T4WA", kind: "join" }));
    expect(window.location.pathname).toBe("/join");
    expect(await screen.findByLabelText("Código de emparejamiento")).toHaveValue("K7Q2-MXR9-T4WA");
  });

  it("explains a join link on a device that is already set up", async () => {
    routeApi({ "GET /pairing/requests": { items: [] }, "GET /vault": vault("ready") });
    window.history.pushState({}, "", "/join?c=K7Q2-MXR9-T4WA");
    render(<App />);
    expect(await screen.findByRole("heading", { name: "Este equipo ya está en tu nube" })).toBeInTheDocument();
  });

  it("routes the Actividad recovery-kit link to Cuenta y nube", async () => {
    routeApi({
      "GET /account": {
        account: null,
        error: null,
        password_hint: null,
        qr: null,
        qr_expires_at: null,
        qr_url: null,
        step: "authorized",
      },
      "GET /pairing/requests": { items: [] },
      "GET /vault": { ...vault("ready"), recovery_kit_saved: false },
    });
    window.history.pushState({}, "", "/settings?section=recovery");
    render(<App />);
    expect(await screen.findByRole("heading", { name: "Kit de recuperación" })).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Cuenta y nube" })).toHaveAttribute("aria-current", "page");
  });
});
