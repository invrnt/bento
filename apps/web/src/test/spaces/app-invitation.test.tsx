import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { apiClient } from "../../api/client";
import { App } from "../../app/App";
import { clearToasts } from "../../components/Toast";
import type { FirstRunProps } from "../../features/onboarding/FirstRun";
import type { InvitePageProps } from "../../features/spaces/join/InvitePage";
import { fakeApi, installMemoryStorage } from "../core/testkit";
import { personalSpace } from "./fixtures";

// The two screens are filled by other pieces; here only what `App` hands them matters.
vi.mock("../../features/spaces/join/InvitePage", () => ({
  InvitePage: ({ link, onBack, onSetUp }: InvitePageProps) => (
    <main>
      <h1>Invitación: {link}</h1>
      <button onClick={onSetUp} type="button">
        Configurar
      </button>
      <button onClick={onBack} type="button">
        Volver
      </button>
    </main>
  ),
}));
vi.mock("../../features/onboarding/FirstRun", () => ({
  FirstRun: ({ invitation, onFinish }: FirstRunProps) => (
    <main>
      <h1>Primer arranque: {invitation ?? "sin invitación"}</h1>
      <button onClick={onFinish} type="button">
        Terminar
      </button>
    </main>
  ),
}));

const link = "bento://invite?v=1&d=secreto";
const vault = (state: string) => ({
  created_at: null,
  devices_count: 1,
  other_vaults: 0,
  reason: null,
  recovery_kit_saved: true,
  recovery_kit_stale: false,
  state,
  usage: { bytes: 0, files: 0 },
  vault_id: state === "ready" ? "vlt_1" : null,
});

beforeEach(() => {
  installMemoryStorage();
});
afterEach(() => {
  cleanup();
  act(() => clearToasts());
  vi.restoreAllMocks();
  window.history.pushState({}, "", "/");
});

function start() {
  const api = fakeApi({
    "GET /spaces": { can_create: false, enabled: true, items: [personalSpace], limit: 4 },
    "GET /spaces/joins": { items: [] },
    "GET /vault": vault("no_vault"),
  });
  vi.spyOn(apiClient, "request").mockImplementation((path, options) => api.client.request(path, options));
  window.history.pushState({}, "", "/invite?d=secreto");
  render(<App />);
  return api;
}

it("comes back to the invitation when setup ends", async () => {
  const api = start();
  expect(await screen.findByRole("heading", { name: `Invitación: ${link}` })).toBeInTheDocument();
  expect(window.location.search).toBe("");

  fireEvent.click(screen.getByRole("button", { name: "Configurar" }));
  expect(await screen.findByRole("heading", { name: `Primer arranque: ${link}` })).toBeInTheDocument();
  expect(window.location.href).not.toContain("secreto");

  api.on("GET /vault", vault("ready"));
  fireEvent.click(screen.getByRole("button", { name: "Terminar" }));
  expect(await screen.findByRole("heading", { name: `Invitación: ${link}` })).toBeInTheDocument();
  expect(window.location.pathname).toBe("/invite");
});

it("forgets it when the person goes back", async () => {
  start();
  fireEvent.click(await screen.findByRole("button", { name: "Volver" }));
  expect(await screen.findByRole("heading", { name: "Primer arranque: sin invitación" })).toBeInTheDocument();
});
