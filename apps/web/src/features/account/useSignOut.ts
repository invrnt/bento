import { useState } from "react";
import { logout } from "../../api/account";
import type { ApiClient } from "../../api/client";
import { rememberLocalMode } from "../onboarding/localMode";

export type SignOut = {
  /** Signs out of Telegram and keeps this device in local mode; runs `onSignedOut` on success. */
  signOut: () => Promise<void>;
  signOutFailed: boolean;
  signingOut: boolean;
};

export function useSignOut(client: ApiClient, onSignedOut: () => void): SignOut {
  const [signingOut, setSigningOut] = useState(false);
  const [signOutFailed, setSignOutFailed] = useState(false);

  async function signOut() {
    setSigningOut(true);
    setSignOutFailed(false);
    try {
      await logout(client);
      rememberLocalMode();
      onSignedOut();
    } catch {
      setSignOutFailed(true);
    } finally {
      setSigningOut(false);
    }
  }

  return { signOut, signOutFailed, signingOut };
}
