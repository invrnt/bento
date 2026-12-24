// /invite page behaviour. The invitation lives in the URL fragment (after "#"), which browsers never send to a
// server. This script reads it locally, shows the names it carries as plain text and builds the bento:// link.
// It makes no network requests, stores nothing and never logs or puts any of it in the title.
import { bindCopyButtons } from "./copy.js";
import { parseInviteFragment } from "./invite-link.js";
import { applyPlatform, detectPlatform } from "./platform.js";

export function mountInvitePage(doc, hash, { clipboard, platform = "desktop", origin = "", now = new Date() } = {}) {
  const parsed = parseInviteFragment(hash, now);
  const ok = parsed.status === "ok";
  applyPlatform(doc, platform);

  for (const section of doc.querySelectorAll("[data-invite-state]")) {
    section.hidden = section.getAttribute("data-invite-state") !== parsed.status;
  }

  const owner = parsed.owner ?? "";
  for (const element of doc.querySelectorAll("[data-invite-space]")) element.textContent = parsed.space ?? "";
  for (const element of doc.querySelectorAll("[data-invite-owner]")) element.textContent = owner;
  for (const element of doc.querySelectorAll("[data-invite-from]")) {
    element.hidden = (element.getAttribute("data-invite-from") === "known") !== (owner !== "");
  }
  for (const element of doc.querySelectorAll("[data-invite-expires]")) {
    element.textContent = ok
      ? new Intl.DateTimeFormat(element.getAttribute("data-invite-expires"), {
          dateStyle: "long",
          timeStyle: "short",
        }).format(parsed.expiresAt)
      : "";
  }

  for (const element of doc.querySelectorAll("[data-invite-open]")) {
    element.setAttribute("href", ok ? parsed.appLink : "bento://invite");
  }

  // The language switch keeps the invitation local by carrying the fragment to the other page.
  for (const link of doc.querySelectorAll("[data-keep-fragment]")) {
    const base = (link.getAttribute("href") ?? "").split("#")[0];
    link.setAttribute("href", parsed.fragment ? `${base}#${parsed.fragment}` : base);
  }

  // Built as Bento writes it (`/invite#`). The address bar has `/invite/#`, which Bento does not accept when pasted.
  bindCopyButtons(
    doc.querySelectorAll("[data-invite-copy]"),
    doc.querySelector("[data-invite-copy-status]"),
    clipboard,
    ok ? `${origin}/invite#${parsed.fragment}` : "",
  );

  return parsed;
}

if (typeof document !== "undefined" && typeof location !== "undefined") {
  const platform = detectPlatform(globalThis.navigator);
  const run = () =>
    mountInvitePage(document, location.hash, {
      clipboard: globalThis.navigator?.clipboard,
      platform,
      origin: location.origin,
    });
  run();
  globalThis.addEventListener("hashchange", run);
}
