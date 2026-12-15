import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { BentoDesktopBridge, UpdateState } from "../../api/settingsDesktop";
import { UpdatePrompt } from "../../features/updates/UpdatePrompt";
import {
  LAUNCH_WINDOW_MS,
  nextStep,
  offeredVersion,
  surfaceFor,
  toastReady,
} from "../../features/updates/updatePromptRules";

vi.hoisted(() => Object.defineProperty(navigator, "language", { configurable: true, value: "es-ES" }));

const available: UpdateState = {
  availableVersion: "0.5.0",
  currentVersion: "0.4.6",
  installKind: "portable",
  installMode: "automatic",
  releaseUrl: "https://github.com/invrnt/bento/releases/tag/v0.5.0",
  status: "available",
};

afterEach(() => {
  delete window.bento;
  vi.restoreAllMocks();
});

function fakeUpdater(initial: UpdateState) {
  let listener: ((state: UpdateState) => void) | undefined;
  const emit = (next: UpdateState) => act(() => listener?.(next));
  const updates = {
    check: vi.fn(async () => initial),
    download: vi.fn(async () => ({ ...initial, status: "downloading" as const })),
    getState: vi.fn(async () => initial),
    install: vi.fn(async () => ({ action: "restarting" as const })),
    onState: (next: (state: UpdateState) => void) => {
      listener = next;
      return vi.fn();
    },
  };
  window.bento = { updates } as unknown as BentoDesktopBridge;
  return { emit, updates };
}

describe("update prompt rules", () => {
  it("offers a version only while there is something to install", () => {
    expect(offeredVersion(available)).toBe("0.5.0");
    expect(offeredVersion({ ...available, status: "not-available" })).toBeNull();
    expect(offeredVersion({ ...available, installMode: "unsupported" })).toBeNull();
  });

  it("opens the modal at launch and the toast later", () => {
    expect(surfaceFor(0)).toBe("modal");
    expect(surfaceFor(LAUNCH_WINDOW_MS + 1)).toBe("toast");
  });

  it("downloads on its own and installs only once asked", () => {
    expect(nextStep(available, false)).toBe("download");
    expect(nextStep({ ...available, status: "downloaded" }, false)).toBeNull();
    expect(nextStep({ ...available, status: "downloaded" }, true)).toBe("install");
    expect(nextStep({ ...available, installMode: "manual" }, true)).toBeNull();
  });

  it("shows the toast once the update is ready (or for a package manager, once it exists)", () => {
    expect(toastReady({ ...available, status: "downloading" })).toBe(false);
    expect(toastReady({ ...available, status: "downloaded" })).toBe(true);
    expect(toastReady({ ...available, installMode: "manual" })).toBe(true);
  });
});

describe("desktop update prompt", () => {
  it("renders nothing outside Bento Desktop", () => {
    const { container } = render(<UpdatePrompt />);
    expect(container).toBeEmptyDOMElement();
  });

  it("at launch, one click downloads with progress and installs on its own", async () => {
    const { emit, updates } = fakeUpdater(available);
    render(<UpdatePrompt />);

    const dialog = await screen.findByRole("dialog", { name: "Bento 0.5.0 está disponible" });
    expect(dialog).toHaveTextContent("Tienes la 0.4.6.");
    fireEvent.click(within(dialog).getByRole("button", { name: "Instalar ahora" }));
    await waitFor(() => expect(updates.download).toHaveBeenCalledOnce());

    emit({ ...available, progress: { percent: 40, totalBytes: 100, transferredBytes: 40 }, status: "downloading" });
    expect(screen.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "40");
    expect(screen.getByRole("button", { name: "Seguir en segundo plano" })).toBeInTheDocument();

    emit({ ...available, status: "downloaded" });
    await waitFor(() => expect(updates.install).toHaveBeenCalledOnce());
    expect(screen.getByText("Instalando. Bento se reiniciará en unos segundos…")).toBeInTheDocument();
  });

  it("'Más tarde' downloads in the background and leaves a toast that cannot be closed", async () => {
    const { emit, updates } = fakeUpdater(available);
    render(<UpdatePrompt />);

    fireEvent.click(await screen.findByRole("button", { name: "Más tarde" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    await waitFor(() => expect(updates.download).toHaveBeenCalledOnce());
    expect(updates.install).not.toHaveBeenCalled();

    emit({ ...available, status: "downloaded" });
    const toast = screen.getByRole("region", { name: "Actualización de Bento" });
    expect(toast).toHaveTextContent("Bento 0.5.0 está lista para instalarse.");
    expect(within(toast).getAllByRole("button")).toHaveLength(1);
    fireEvent.click(within(toast).getByRole("button", { name: "Instalar y reiniciar" }));
    await waitFor(() => expect(updates.install).toHaveBeenCalledOnce());
  });

  it("while the person is working, skips the modal and ends in the toast", async () => {
    const start = Date.now();
    vi.spyOn(Date, "now").mockReturnValue(start + LAUNCH_WINDOW_MS + 1000);
    const { emit, updates } = fakeUpdater({ ...available, status: "idle", availableVersion: undefined });
    render(<UpdatePrompt />);
    await waitFor(() => expect(updates.getState).toHaveBeenCalled());

    emit(available);
    await waitFor(() => expect(updates.download).toHaveBeenCalledOnce());
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    emit({ ...available, status: "downloaded" });
    expect(screen.getByRole("region", { name: "Actualización de Bento" })).toBeInTheDocument();
  });

  it("points a package-manager install to the release page instead of downloading", async () => {
    const manual: UpdateState = { ...available, installKind: "pacman", installMode: "manual" };
    const { updates } = fakeUpdater(manual);
    updates.install.mockResolvedValue({ action: "manual" } as never);
    render(<UpdatePrompt />);

    const dialog = await screen.findByRole("dialog", { name: "Bento 0.5.0 está disponible" });
    expect(dialog).toHaveTextContent("Instalaste Bento con pacman (un paquete de AUR)");
    fireEvent.click(within(dialog).getByRole("button", { name: "Ver cómo actualizar" }));
    await waitFor(() => expect(updates.install).toHaveBeenCalledOnce());
    expect(updates.download).not.toHaveBeenCalled();
  });

  it("says so when the person dismisses the password prompt and lets them retry", async () => {
    const { emit, updates } = fakeUpdater({ ...available, installKind: "deb", status: "downloaded" });
    render(<UpdatePrompt />);
    fireEvent.click(await screen.findByRole("button", { name: "Instalar ahora" }));
    await waitFor(() => expect(updates.install).toHaveBeenCalledOnce());

    emit({ ...available, error: { code: "updates_install_cancelled" }, installKind: "deb", status: "error" });
    expect(screen.getByText(/Cancelaste la instalación/)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Reintentar" }));
    await waitFor(() => expect(updates.check).toHaveBeenCalledOnce());
  });
});
