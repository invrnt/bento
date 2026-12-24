/** The data of an invitation: `/invite?d=…` (the desktop's deep link) or `/invite#v=1&d=…` (the site's link). */
export function inviteLinkFromLocation(search: string, hash = ""): string | null {
  const data =
    new URLSearchParams(search).get("d")?.trim() || new URLSearchParams(hash.replace(/^#/, "")).get("d")?.trim();
  return data ? `bento://invite?v=1&d=${encodeURIComponent(data)}` : null;
}

/** Where a `bento://invite?…` or `https://…/invite#…` link opens in the app; null when it carries no invitation. */
export function inviteHref(link: string): string | null {
  const data = /[?#&]d=([^&#\s]+)/.exec(link)?.[1];
  if (!data) return null;
  try {
    return `/invite?d=${encodeURIComponent(decodeURIComponent(data))}`;
  } catch {
    return null;
  }
}
