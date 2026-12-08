import { getAccount } from "../../api/account";
import type { ApiClient } from "../../api/client";
import { getVault } from "../../api/vault";
import { usePolledResource } from "../../lib/usePolledResource";
import { activityStore } from "../activity/activityStore";
import type { SettingsSection } from "./sections";

/** Which cloud data a settings section reads: the vault (account, devices, backup) and the account. */
export function sectionCloudNeeds(section: SettingsSection): { account: boolean; vault: boolean } {
  return {
    account: section === "account" || section === "devices",
    vault: section === "account" || section === "devices" || section === "backup",
  };
}

/** The vault and account for the open section, loaded once per section; nothing for the local-only ones. */
export function useSettingsCloud(client: ApiClient, section: SettingsSection) {
  const needs = sectionCloudNeeds(section);
  const vault = usePolledResource(
    () => (needs.vault ? getVault(client) : Promise.resolve(null)),
    null,
    needs.vault ? section : "none",
  );
  const account = usePolledResource(
    () => (needs.account ? getAccount(client) : Promise.resolve(null)),
    null,
    needs.account ? section : "none",
  );

  function refresh() {
    void vault.refresh();
    void account.refresh();
    // Reviews, removals and new kits clear Activity items: update the status pill now.
    void activityStore.refresh();
  }

  return { account, refresh, vault };
}
