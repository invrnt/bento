import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { TelemetryStatus } from "../../api/telemetry";
import { TelemetryCard } from "../../features/settings/TelemetryCard";

const batch = { day: "2026-12-27", events: [{ name: "app.active", background_only: false }] };

function status(overrides: Partial<TelemetryStatus> = {}): TelemetryStatus {
  return {
    install: "ab".repeat(32),
    level: "minimal",
    locked: false,
    pending: [],
    sent: [{ batch, sent_at: "2026-12-27T10:00:00Z" }],
    source: "default",
    ...overrides,
  };
}

function setup(initial: TelemetryStatus) {
  const api = {
    forget: vi.fn(async () => status({ install: null, sent: [] })),
    get: vi.fn(async () => initial),
    reset: vi.fn(async () => status({ install: null })),
    setLevel: vi.fn(async (level: "off" | "minimal") => status({ level, source: "saved" })),
  };
  render(<TelemetryCard api={api} />);
  return api;
}

describe("TelemetryCard", () => {
  it("turns statistics off and on with the switch", async () => {
    const api = setup(status());
    const toggle = await screen.findByRole("checkbox", { name: "Enviar estadísticas de uso" });
    await waitFor(() => expect(toggle).toBeChecked());
    fireEvent.click(toggle);
    await waitFor(() => expect(api.setLevel).toHaveBeenCalledWith("off"));
    await waitFor(() => expect(toggle).not.toBeChecked());
  });

  it("shows exactly what was sent", async () => {
    setup(status());
    fireEvent.click(await screen.findByRole("button", { name: "Ver lo que se envía" }));
    expect(await screen.findByText(/"app.active"/)).toBeInTheDocument();
    expect(screen.getByText(/Seudónimo: abab/)).toBeInTheDocument();
  });

  it("deletes what was sent", async () => {
    const api = setup(status());
    fireEvent.click(await screen.findByRole("button", { name: "Borrar mis datos enviados" }));
    await waitFor(() => expect(api.forget).toHaveBeenCalled());
    expect(await screen.findByText(/Pedimos el borrado/)).toBeInTheDocument();
  });

  it("explains a switch locked by DO_NOT_TRACK", async () => {
    setup(status({ level: "off", locked: true, source: "do_not_track" }));
    expect(await screen.findByText(/DO_NOT_TRACK está activo/)).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: "Enviar estadísticas de uso" })).toBeDisabled();
  });
});
