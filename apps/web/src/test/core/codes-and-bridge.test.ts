import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../../api/client";
import type { VaultStatus } from "../../api/vault";
import { backupErrorKey } from "../../features/onboarding/backupSources";
import {
  isLaunchAtLoginError,
  onDeepLink,
  openTakeout,
  pickFiles,
  savePageAsPdf,
  secureStorageMode,
  setDesktopPreferences,
  TooManyFilesError,
} from "../../features/onboarding/desktopHost";
import { decideGate } from "../../features/onboarding/useAppGate";
import { formatPairingInput, isCompletePairingCode, pairingCodeFromLocation } from "../../features/pairing/pairingCode";
import { pairingProblem } from "../../features/pairing/pairingErrors";
import {
  firstMismatchedGroup,
  formatRecoveryInput,
  isCompleteRecoveryCode,
  matchesRecoveryCode,
  recoveryErrorKey,
  recoveryGroups,
  recoveryQrFrom,
} from "../../features/recovery/recoveryCode";
import { installBridge, recoveryCode, removeBridge } from "./testkit";

afterEach(removeBridge);

const vault = (state: VaultStatus["state"]): VaultStatus => ({
  created_at: null,
  devices_count: 1,
  other_vaults: 0,
  reason: null,
  recovery_kit_saved: false,
  recovery_kit_stale: false,
  state,
  usage: { bytes: 0, files: 0 },
  vault_id: null,
});

describe("pairing codes", () => {
  it("formats typed codes and pasted links as XXXX-XXXX-XXXX", () => {
    expect(formatPairingInput("k7q2mxr9t4wa")).toBe("K7Q2-MXR9-T4WA");
    expect(formatPairingInput("k7q2")).toBe("K7Q2");
    expect(formatPairingInput("k7q2m")).toBe("K7Q2-M");
    expect(formatPairingInput("bento://join?v=1&c=K7Q2-MXR9-T4WA")).toBe("K7Q2-MXR9-T4WA");
    expect(formatPairingInput("https://bento.app/join#v=1&c=K7Q2-MXR9-T4WA")).toBe("K7Q2-MXR9-T4WA");
    expect(formatPairingInput("K7Q2 MXR9 T4WA extra")).toBe("K7Q2-MXR9-T4WA");
    // Crockford aliases: O → 0, I/L → 1; U is not part of the alphabet.
    expect(formatPairingInput("oilu")).toBe("011");
  });

  it("knows when a code is complete and reads prefilled codes from the location", () => {
    expect(isCompletePairingCode("K7Q2-MXR9-T4W")).toBe(false);
    expect(isCompletePairingCode("k7q2-mxr9-t4wa")).toBe(true);
    expect(pairingCodeFromLocation("?c=k7q2mxr9t4wa")).toBe("K7Q2-MXR9-T4WA");
    expect(pairingCodeFromLocation("", "#v=1&c=K7Q2-MXR9-T4WA")).toBe("K7Q2-MXR9-T4WA");
    expect(pairingCodeFromLocation("")).toBe("");
  });

  it("groups error codes into actionable problems", () => {
    expect(pairingProblem("pairing_code_invalid")).toBe("wrongCode");
    expect(pairingProblem("pairing_confirm_failed")).toBe("wrongCode");
    expect(pairingProblem("relay_unavailable")).toBe("relayUnavailable");
    expect(pairingProblem("room_not_found")).toBe("notFound");
    expect(pairingProblem("rate_limited")).toBe("rateLimited");
    expect(pairingProblem("telegram_login_failed")).toBe("telegramLogin");
    expect(pairingProblem("network_error")).toBe("network");
    expect(pairingProblem("pairing_request_taken")).toBe("requestTaken");
    expect(pairingProblem("pairing_vault_ambiguous")).toBe("vaultAmbiguous");
    expect(pairingProblem("pairing_device_removed")).toBe("deviceRemoved");
    expect(pairingProblem("server_error")).toBe("generic");
    expect(pairingProblem(null)).toBe("generic");
  });
});

describe("recovery codes", () => {
  it("shows 9 groups of 4 and checks the whole code", () => {
    expect(recoveryGroups(recoveryCode)).toHaveLength(9);
    expect(matchesRecoveryCode(recoveryCode, "k7qm 3xra 9tpw hhm2 zx4d 8c1v qq7n wmb3 r2kd")).toBe(true);
    expect(matchesRecoveryCode(recoveryCode, `bento-recovery:${recoveryCode}`)).toBe(true);
    expect(matchesRecoveryCode(recoveryCode, "R2KD")).toBe(false);
    // A mistake before the last group, which only carries the checksum, is caught too.
    expect(matchesRecoveryCode(recoveryCode, recoveryCode.replace("K7QM", "K7QN"))).toBe(false);
    expect(firstMismatchedGroup(recoveryCode, recoveryCode.replace("ZX4D", "ZX4O"))).toBe(5);
    expect(firstMismatchedGroup(recoveryCode, recoveryCode.toLowerCase())).toBeNull();
  });

  it("formats while typing, ignores the bento-recovery prefix casing and caps the length", () => {
    expect(formatRecoveryInput("k7qm3xra")).toBe("K7QM-3XRA");
    expect(isCompleteRecoveryCode(recoveryCode.toLowerCase().replaceAll("-", ""))).toBe(true);
    expect(formatRecoveryInput(`${recoveryCode}ABCD`)).toBe(recoveryCode);
  });

  it("maps unlock errors and reads an optional kit QR", () => {
    expect(recoveryErrorKey("recovery_code_invalid", "join.recovery.failed")).toBe("join.recovery.invalid");
    expect(recoveryErrorKey("recovery_code_checksum", "join.recovery.failed")).toBe("recovery.error.checksum");
    expect(recoveryErrorKey("server_error", "join.recovery.failed")).toBe("join.recovery.failed");
    expect(recoveryQrFrom({ recovery_code: recoveryCode })).toBeNull();
    expect(recoveryQrFrom({ recovery_qr: { rows: ["1"], size: 1 } })).toEqual({ rows: ["1"], size: 1 });
  });
});

describe("backup folder errors", () => {
  it("explains why a folder was refused", () => {
    const refused = (reason: string) =>
      new ApiError("Bad", 400, { error: { code: "backup_source_invalid", details: { reason }, message: "" } });
    expect(backupErrorKey(refused("filesystem_root"))).toBe("backup.error.root");
    expect(backupErrorKey(refused("inside_data_dir"))).toBe("backup.error.dataDir");
    expect(backupErrorKey(refused("overlap"))).toBe("backup.error.overlap");
    expect(backupErrorKey(refused("not_directory"))).toBe("backup.error.missing");
    expect(backupErrorKey(refused("unreadable"))).toBe("backup.error.unreadable");
    expect(backupErrorKey(new Error("boom"))).toBe("backup.error.generic");
  });
});

describe("first-run gate", () => {
  it("shows first run for signed-out or vault-less devices unless local mode was chosen", () => {
    expect(decideGate(vault("signed_out"), false)).toEqual({ kind: "first-run" });
    expect(decideGate(vault("no_vault"), false)).toEqual({ kind: "first-run" });
    expect(decideGate(vault("signed_out"), true).kind).toBe("app");
    expect(decideGate(vault("locked"), false)).toEqual({ kind: "locked" });
    // Removed by another device: the gate explains it before offering to join again.
    expect(decideGate({ ...vault("locked"), reason: "device_removed" }, true)).toEqual({
      kind: "locked",
      removed: true,
    });
    expect(decideGate({ ...vault("locked"), reason: "something_new" }, false)).toEqual({ kind: "locked" });
    // Signed out after being attached to a cloud: reconnect instead of the first-run welcome.
    expect(decideGate({ ...vault("signed_out"), reason: "session_closed" }, false)).toEqual({
      kind: "first-run",
      reconnect: "session_closed",
    });
    expect(decideGate({ ...vault("signed_out"), reason: "device_removed" }, false)).toEqual({
      kind: "first-run",
      reconnect: "device_removed",
    });
    expect(decideGate({ ...vault("signed_out"), reason: "session_closed" }, true).kind).toBe("app");
    expect(decideGate(vault("ready"), false).kind).toBe("app");
    expect(decideGate(vault("bootstrapping"), false).kind).toBe("app");
    expect(decideGate(vault("local_only"), false).kind).toBe("app");
    expect(decideGate(null, false)).toEqual({ kind: "app", vault: null });
  });
});

describe("desktop bridge adapter", () => {
  it("is inert in the browser", async () => {
    expect(onDeepLink(vi.fn())()).toBeUndefined();
    await expect(savePageAsPdf("Kit")).resolves.toBeNull();
    await expect(setDesktopPreferences({ launchAtLogin: true })).resolves.toBeNull();
  });

  it("passes only well-formed join links", () => {
    let emit: (link: unknown) => void = () => undefined;
    installBridge({
      onDeepLink: vi.fn((listener) => {
        emit = listener;
        return vi.fn();
      }),
    });
    const listener = vi.fn();
    onDeepLink(listener);
    emit({ code: "k7q2-mxr9-t4wa", kind: "join" });
    emit({ code: "K7Q2-MXR9", kind: "join" });
    emit({ code: "K7Q2-MXR9-T4WA", kind: "other" });
    expect(listener).toHaveBeenCalledTimes(1);
    expect(listener).toHaveBeenCalledWith({ code: "K7Q2-MXR9-T4WA", kind: "join" });
  });

  it("normalizes PDF results, secure storage modes and login item errors", async () => {
    installBridge({ savePageAsPdf: vi.fn(async () => ({ saved: false })) });
    await expect(savePageAsPdf("Kit")).resolves.toEqual({ fileName: undefined, saved: false });
    expect(secureStorageMode({ secureStorage: "file" } as never)).toBe("file");
    expect(secureStorageMode({ secureStorage: "available" } as never)).toBe("os");
    expect(secureStorageMode(null)).toBeNull();
    expect(
      isLaunchAtLoginError(
        new Error("Error invoking remote method 'bento:preferences-set': Error: preferences_launch_at_login_failed"),
      ),
    ).toBe(true);
    expect(isLaunchAtLoginError(new Error("TypeError"))).toBe(false);
  });

  it("opens Google Takeout through the host and reports too many picked files", async () => {
    await expect(openTakeout()).resolves.toBeUndefined();
    const open = vi.fn(async () => undefined);
    const pick = vi.fn(async () => ({ canceled: true, maxFiles: 200 }));
    installBridge({ openTakeout: open, pickFiles: pick });
    await openTakeout();
    expect(open).toHaveBeenCalledWith();
    const picked = pickFiles({ extensions: ["zip"], filterName: "Zip" });
    await expect(picked).rejects.toBeInstanceOf(TooManyFilesError);
    await expect(picked).rejects.toMatchObject({ maxFiles: 200 });
    pick.mockResolvedValueOnce({ canceled: false, paths: ["/a.zip"] } as never);
    await expect(pickFiles({ extensions: ["zip"], filterName: "Zip" })).resolves.toEqual(["/a.zip"]);
  });
});
