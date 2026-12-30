import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AccountStatus } from "../../api/account";
import type { VaultStatus } from "../../api/vault";
import { ConnectedBackupBanner } from "../../features/backup/BackupBanner";
import { BackupDialog } from "../../features/backup/BackupDialog";
import { BackupSidebarCard } from "../../features/backup/BackupSidebarCard";
import {
  BANNER_SNOOZE_MS,
  backupChanged,
  closeBackupDialog,
  isBannerSnoozed,
  needsBackup,
  openBackupDialog,
  snoozeBanner,
} from "../../features/backup/backupNudge";
import { fakeApi, installMemoryStorage, qrMatrix, recoveryCode, sequence } from "./testkit";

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

beforeEach(() => {
  installMemoryStorage();
});

afterEach(() => {
  cleanup();
  closeBackupDialog();
});

describe("needsBackup", () => {
  it("asks for a backup only while the library has no cloud copy", () => {
    expect(needsBackup(vault({ state: "local_only" }))).toBe(true);
    expect(needsBackup(vault({ state: "no_vault" }))).toBe(true);
    expect(needsBackup(vault({ state: "signed_out" }))).toBe(true);
    // A device that lost its session reconnects to the cloud it already has.
    expect(needsBackup(vault({ reason: "session_closed", state: "signed_out" }))).toBe(false);
    expect(needsBackup(vault({ state: "ready" }))).toBe(false);
    expect(needsBackup(vault({ state: "bootstrapping" }))).toBe(false);
    expect(needsBackup(vault({ state: "locked" }))).toBe(false);
    expect(needsBackup(null)).toBe(false);
  });
});

describe("banner snooze", () => {
  it("hides the banner for a week", () => {
    const now = Date.UTC(2026, 11, 30);
    expect(isBannerSnoozed(now)).toBe(false);
    snoozeBanner(now);
    expect(isBannerSnoozed(now + BANNER_SNOOZE_MS - 1)).toBe(true);
    expect(isBannerSnoozed(now + BANNER_SNOOZE_MS)).toBe(false);
  });
});

describe("sidebar card", () => {
  it("says how many files are only on this device and opens the backup", () => {
    const onActivate = vi.fn();
    render(<BackupSidebarCard files={142} onActivate={onActivate} />);
    expect(screen.getByRole("heading", { name: "Sin respaldo" })).toBeInTheDocument();
    expect(screen.getByText("142 archivos están solo en este equipo.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Activar respaldo" }));
    expect(onActivate).toHaveBeenCalledOnce();
  });

  it("explains what happens before the first file", () => {
    render(<BackupSidebarCard files={0} onActivate={() => undefined} />);
    expect(
      screen.getByText("Lo que guardes quedará solo en este equipo hasta que actives el respaldo."),
    ).toBeInTheDocument();
  });
});

describe("banner", () => {
  it("shows while files have no backup and hides for a week with «Ahora no»", async () => {
    const fetchVault = vi.fn(async () => vault({ state: "local_only", usage: { bytes: 10, files: 3 } }));
    render(<ConnectedBackupBanner fetchVault={fetchVault} />);
    expect(
      await screen.findByRole("heading", { name: "Respalda tus 3 archivos gratis en tu Telegram" }),
    ).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Ahora no" }));
    expect(screen.queryByTestId("backup-banner")).not.toBeInTheDocument();
    expect(isBannerSnoozed()).toBe(true);
  });

  it("stays away with nothing to lose or once the backup is on", async () => {
    const empty = vi.fn(async () => vault({ state: "local_only" }));
    const { unmount } = render(<ConnectedBackupBanner fetchVault={empty} />);
    await waitFor(() => expect(empty).toHaveBeenCalled());
    expect(screen.queryByTestId("backup-banner")).not.toBeInTheDocument();
    unmount();

    const ready = vi.fn(async () => vault({ usage: { bytes: 10, files: 3 } }));
    render(<ConnectedBackupBanner fetchVault={ready} />);
    await waitFor(() => expect(ready).toHaveBeenCalled());
    expect(screen.queryByTestId("backup-banner")).not.toBeInTheDocument();
  });

  it("reads the vault again when the backup turns on", async () => {
    const fetchVault = vi
      .fn<() => Promise<VaultStatus>>()
      .mockResolvedValueOnce(vault({ state: "local_only", usage: { bytes: 10, files: 3 } }))
      .mockResolvedValue(vault({ usage: { bytes: 10, files: 3 } }));
    render(<ConnectedBackupBanner fetchVault={fetchVault} />);
    await screen.findByTestId("backup-banner");
    openBackupDialog();
    backupChanged();
    await waitFor(() => expect(screen.queryByTestId("backup-banner")).not.toBeInTheDocument());
  });
});

describe("backup dialog", () => {
  function setup(routes: Record<string, unknown>) {
    const api = fakeApi({
      "GET /vault": vault({ state: "no_vault" }),
      "POST /account/login/qr": status({ qr: qrMatrix, qr_url: "tg://login?token=abc", step: "qr_pending" }),
      "POST /vault": { recovery_code: recoveryCode, vault: vault() },
      ...routes,
    });
    const handlers = { onConnected: vi.fn(), onExistingVault: vi.fn(), onOpenChange: vi.fn() };
    render(<BackupDialog client={api.client} loginPollIntervalMs={10} open qrRefreshMs={60_000} {...handlers} />);
    return { api, ...handlers };
  }

  it("signs in with the QR and turns the backup on in one step, without the kit", async () => {
    const { api, onConnected } = setup({
      "GET /account": sequence(status(), status({ qr: qrMatrix, step: "qr_pending" }), authorized),
    });
    expect(await screen.findByRole("dialog", { name: "Activa tu respaldo gratis" })).toBeInTheDocument();
    expect(screen.getByText("Nada se borra de este equipo. Puedes seguir usando Bento.")).toBeInTheDocument();
    await waitFor(() => expect(onConnected).toHaveBeenCalledOnce());
    expect(api.callsTo("POST /vault")).toHaveLength(1);
    expect(screen.queryByText(/kit de recuperación/i)).not.toBeInTheDocument();
  });

  it("goes straight to creating the cloud when Telegram is already connected", async () => {
    const { api, onConnected } = setup({ "GET /account": authorized });
    await waitFor(() => expect(onConnected).toHaveBeenCalledOnce());
    expect(api.callsTo("POST /account/login/qr")).toHaveLength(0);
  });

  it("hands over to joining when the account already has a Bento cloud", async () => {
    const { api, onExistingVault } = setup({ "GET /account": authorized, "GET /vault": vault({ state: "locked" }) });
    await waitFor(() => expect(onExistingVault).toHaveBeenCalledOnce());
    expect(api.callsTo("POST /vault")).toHaveLength(0);
  });
});
