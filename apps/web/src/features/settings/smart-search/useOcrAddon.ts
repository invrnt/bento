import { useEffect, useRef, useState } from "react";
import type { AddonListResponse, AddonStatus } from "../../../api/addons";
import { installAddon, listAddons } from "../../../api/addons";
import type { ApiClient } from "../../../api/client";

const ocrAddonId = "ocr";

export function findOcrAddon(response: AddonListResponse): AddonStatus | null {
  return response.items.find((item) => item.id === ocrAddonId) ?? null;
}

/** The add-on is downloading or being checked: poll it and keep the switch busy. */
export function isAddonWorking(addon: AddonStatus | null): boolean {
  return addon?.state === "downloading" || addon?.state === "verifying";
}

/** A failed install keeps the progress it reached so the retry starts from a familiar place. */
export function failedOcrAddon(previous: AddonStatus | null): AddonStatus {
  return {
    id: ocrAddonId,
    installed: false,
    state: "error",
    source: "none",
    bytes_done: previous?.bytes_done ?? 0,
    bytes_total: previous?.bytes_total ?? 0,
    error: "download_failed",
  };
}

/** Keep a non-default provider (e.g. `mock` in development) when it was already on. */
export function ocrOnValue(saved: unknown): string {
  return typeof saved === "string" && saved !== "disabled" ? saved : "rapidocr";
}

/**
 * The OCR add-on: read once, polled while it downloads or verifies, and installed on demand.
 * `onInstalled` runs when it becomes ready, so the caller can switch OCR on.
 */
export function useOcrAddon(client: ApiClient, onInstalled: () => void) {
  const [addon, setAddon] = useState<AddonStatus | null>(null);
  const [installing, setInstalling] = useState(false);
  const onInstalledRef = useRef(onInstalled);
  onInstalledRef.current = onInstalled;

  function settle(next: AddonStatus | null) {
    if (next?.installed) {
      setInstalling(false);
      onInstalledRef.current();
    } else if (next?.state === "error") {
      setInstalling(false);
    }
  }

  useEffect(() => {
    let active = true;
    void listAddons(client)
      .then((res) => {
        if (active) setAddon(findOcrAddon(res));
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [client]);

  const working = isAddonWorking(addon);
  // biome-ignore lint/correctness/useExhaustiveDependencies: settle only reads refs and state setters
  useEffect(() => {
    if (!working) return;
    let active = true;
    const timer = window.setInterval(() => {
      void listAddons(client)
        .then((res) => {
          if (!active) return;
          const found = findOcrAddon(res);
          setAddon(found);
          settle(found);
        })
        .catch(() => undefined);
    }, 800);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [client, working]);

  async function install() {
    setInstalling(true);
    try {
      const next = await installAddon(ocrAddonId, client);
      setAddon(next);
      settle(next);
    } catch {
      setInstalling(false);
      setAddon((previous) => failedOcrAddon(previous));
    }
  }

  return { addon, busy: installing || working, install };
}
