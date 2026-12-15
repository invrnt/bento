import { useCallback, useEffect, useRef, useState } from "react";

import { canInstall, useUpdateController } from "../settings/useUpdateController";
import { nextStep, offeredVersion, type PromptSurface, surfaceFor } from "./updatePromptRules";

const launchedAt = Date.now();

/**
 * Drives the desktop update prompt: a new version found at launch opens the modal ("Instalar ahora" downloads and
 * installs in one go); one found while the person is working downloads in the background and ends in a toast that
 * stays until they install. Nothing is remembered between launches, so the next launch asks again.
 */
export function useUpdatePrompt(currentVersion: string, now: () => number = Date.now) {
  const updater = useUpdateController(currentVersion);
  const { state } = updater;
  const [surface, setSurface] = useState<PromptSurface>("none");
  const [installRequested, setInstallRequested] = useState(false);
  const promptedVersion = useRef<string | null>(null);
  const lastStep = useRef<string | null>(null);
  const version = offeredVersion(state);

  useEffect(() => {
    if (!version || promptedVersion.current === version || state.status === "error") return;
    promptedVersion.current = version;
    setInstallRequested(false);
    setSurface(surfaceFor(now() - launchedAt));
  }, [now, state.status, version]);

  // Toast and "Más tarde" also download in the background; the modal's button adds the install.
  useEffect(() => {
    if (surface === "none") return;
    const step = nextStep(state, installRequested);
    const key = step ? `${step}:${state.availableVersion}` : null;
    if (!step || lastStep.current === key) return;
    lastStep.current = key;
    if (step === "download") void updater.download();
    else void updater.install();
  }, [installRequested, state, surface, updater]);

  const install = useCallback(() => {
    lastStep.current = null;
    if (state.installMode === "manual") {
      if (canInstall(state)) void updater.install();
      return;
    }
    setInstallRequested(true);
    // After a failure, look again: the check brings back "available" (or the verified download).
    if (state.status === "error") void updater.check();
  }, [state, updater]);

  const later = useCallback(() => {
    setInstallRequested(false);
    setSurface("toast");
  }, []);

  return { install, installRequested, later, state, surface, supported: updater.supported };
}
