/** Where an invitation is read. Its address never keeps the link: `App` holds it in memory only. */
export const invitePath = "/invite";

/** The data of an invitation: `/invite?d=…` or `/invite#v=1&d=…` (the site's link). */
export function inviteLinkFromLocation(search: string, hash = ""): string | null {
  return inviteLink(search) ?? inviteLink(hash);
}

/** A `bento://invite?…` or `https://…/invite#…` link as the engine takes it; null when it carries no invitation. */
export function inviteLink(link: string): string | null {
  const data = /[?#&]d=([^&#\s]+)/.exec(link)?.[1];
  if (!data) return null;
  try {
    return `bento://invite?v=1&d=${encodeURIComponent(decodeURIComponent(data))}`;
  } catch {
    return null;
  }
}
