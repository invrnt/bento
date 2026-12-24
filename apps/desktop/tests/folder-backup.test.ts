import { mkdir, mkdtemp, realpath, rm, symlink, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  backupFailureReason,
  FolderBackupController,
  MAX_BACKUP_FOLDERS,
  validateBackupFolders,
} from "../src/main/folder-backup";
import type { SharedSpace } from "../src/main/spaces";

const roots: string[] = [];

const FAMILY: SharedSpace = {
  id: "spc_AAAAAAAAAAAAAAAAAAAAAA",
  name: "Familia",
  ownerName: "Ana",
  state: "active",
  open: true,
};

async function workspace(): Promise<string> {
  const root = await mkdtemp(path.join(os.tmpdir(), "bento-folder-backup-"));
  roots.push(root);
  return realpath(root);
}

afterEach(async () => {
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

function response(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), { status, headers: { "Content-Type": "application/json" } });
}

describe("backup folder validation", () => {
  it("keeps existing folders in canonical form, once, and explains the rest", async () => {
    const root = await workspace();
    const photos = path.join(root, "Fotos");
    await mkdir(photos);
    await writeFile(path.join(root, "nota.txt"), "x");
    await symlink(photos, path.join(root, "enlace"));
    const result = await validateBackupFolders([
      photos,
      path.join(root, "enlace"),
      path.join(root, "nota.txt"),
      path.join(root, "falta"),
      "relativa",
      42,
      path.parse(root).root,
    ]);
    expect(result.accepted).toEqual([photos]);
    expect(result.failed.map((failure) => failure.reason)).toEqual([
      "not_directory",
      "missing",
      "invalid",
      "invalid",
      "root",
    ]);
  });

  it("caps a hand-off", async () => {
    const root = await workspace();
    const many = Array.from({ length: MAX_BACKUP_FOLDERS + 5 }, (_, index) => path.join(root, `f${index}`));
    const result = await validateBackupFolders(many);
    expect(result.failed).toHaveLength(MAX_BACKUP_FOLDERS);
  });

  it("maps engine rejections to their reason", () => {
    const rejected = (reason: string) => ({ error: { code: "backup_source_invalid", details: { reason } } });
    expect(backupFailureReason(rejected("duplicate"))).toBe("duplicate");
    expect(backupFailureReason(rejected("overlap"))).toBe("overlap");
    expect(backupFailureReason(rejected("inside_data_dir"))).toBe("data_dir");
    expect(backupFailureReason(rejected("not_readable"))).toBe("unreadable");
    expect(backupFailureReason({ code: "backup_source_invalid", details: { reason: "filesystem_root" } })).toBe("root");
    expect(backupFailureReason(null)).toBe("failed");
    expect(backupFailureReason({ error: { code: "space_not_found" } })).toBe("space_ended");
    expect(backupFailureReason({ error: { code: "space_not_ready" } })).toBe("space_not_ready");
  });
});

describe("FolderBackupController", () => {
  async function fixture(options: { confirm?: boolean; ready?: boolean; space?: SharedSpace } = {}) {
    const root = await workspace();
    const photos = path.join(root, "Fotos");
    const notes = path.join(root, "Notas");
    await mkdir(photos);
    await mkdir(notes);
    const apiFetch = vi.fn(async (_pathname: string, init?: RequestInit) => {
      const body = JSON.parse(String(init?.body)) as { path: string };
      return body.path === notes
        ? response(409, { error: { code: "backup_source_invalid", details: { reason: "overlap" } } })
        : response(201, { id: "src_1", since_ms: options.space ? 1_766_500_000_000 : null });
    });
    const confirm = vi.fn(async (_folders: string[]) =>
      options.confirm === false ? null : { space: options.space ?? null },
    );
    const onComplete = vi.fn();
    const timers: Array<() => void> = [];
    const controller = new FolderBackupController({
      client: { apiFetch },
      waitUntilReady: async () => {
        if (options.ready === false) throw new Error("not ready");
      },
      confirm,
      onComplete,
      schedule: (callback) => {
        timers.push(callback);
        return () => undefined;
      },
    });
    return { apiFetch, confirm, controller, notes, onComplete, photos, root, timers };
  }

  it("asks once for a burst of folders, then adds each and reports per folder", async () => {
    const { apiFetch, confirm, controller, notes, onComplete, photos } = await fixture();
    const summary = await controller.enqueue([photos, notes, photos]);
    expect(confirm).toHaveBeenCalledExactlyOnceWith([photos, notes]);
    expect(apiFetch).toHaveBeenCalledWith(
      "/api/backup/sources",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ path: photos, label: "Fotos" }) }),
    );
    expect(summary).toEqual({ added: [photos], failed: [{ path: notes, reason: "overlap" }] });
    expect(onComplete).toHaveBeenCalledWith(summary);
  });

  it("sends the chosen shared space without a start point and reports that only new files go", async () => {
    const { apiFetch, controller, photos } = await fixture({ space: FAMILY });
    const summary = await controller.enqueue([photos]);
    expect(JSON.parse(String(apiFetch.mock.calls[0]?.[1]?.body))).toEqual({
      path: photos,
      label: "Fotos",
      space_id: FAMILY.id,
    });
    expect(summary).toEqual({ added: [photos], failed: [], space: FAMILY, onlyNew: true });
  });

  it("adds nothing when the person declines", async () => {
    const { apiFetch, controller, onComplete, photos } = await fixture({ confirm: false });
    await expect(controller.enqueue([photos])).resolves.toBeNull();
    expect(apiFetch).not.toHaveBeenCalled();
    expect(onComplete).not.toHaveBeenCalled();
  });

  it("never asks about paths that are not folders", async () => {
    const { confirm, controller, onComplete, root } = await fixture();
    await controller.enqueue([path.join(root, "falta")]);
    expect(confirm).not.toHaveBeenCalled();
    expect(onComplete).toHaveBeenCalledWith({
      added: [],
      failed: [{ path: path.join(root, "falta"), reason: "missing" }],
    });
  });

  it("reports every folder as not ready when Bento cannot start its engine", async () => {
    const { apiFetch, controller, photos } = await fixture({ ready: false });
    await expect(controller.enqueue([photos])).resolves.toEqual({
      added: [],
      failed: [{ path: photos, reason: "not_ready" }],
    });
    expect(apiFetch).not.toHaveBeenCalled();
  });

  it("gathers separate hand-offs (one Explorer process per folder) into one question", async () => {
    const { confirm, controller, notes, photos, timers } = await fixture();
    controller.request([photos]);
    controller.request([notes, photos]);
    timers.at(-1)!();
    await vi.waitFor(() => expect(confirm).toHaveBeenCalledExactlyOnceWith([photos, notes]));
  });
});
