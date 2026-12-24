// Invitation parsing for the /invite page. Pure functions, no DOM and no network.
// Format (docs/architecture/shared-spaces.md § Invitations): `v=1&d=<unpadded base64url of a JSON object>`.
// The checks are those of the engine (bento-domain/src/space_invites.rs), so the page never offers to open
// an invitation that Bento would refuse as damaged.

export const SUPPORTED_VERSION = "1";

const MAX_LINK_LENGTH = 8 * 1024;
const MAX_SPACE_NAME = 40;
const MAX_OWNER_NAME = 255;
const MAX_OWNER_SHOWN = 64;
const MAX_DATE_SECONDS = 8.64e12;
const INVITE_ID = /^inv_[A-Za-z0-9_-]{1,60}$/u;
const SPACE_ID = /^spc_[A-Za-z0-9_-]{22}$/u;
const TELEGRAM_HASH = /^[A-Za-z0-9_-]{1,128}$/u;
const CONTROL = /\p{Cc}/u;

/** Bytes of a strict, canonical, unpadded base64url string, or null. */
function decodeBase64Url(text) {
  if (typeof text !== "string" || !/^[A-Za-z0-9_-]+$/u.test(text) || text.length % 4 === 1) return null;
  const binary = atob(text.replaceAll("-", "+").replaceAll("_", "/"));
  const canonical = btoa(binary).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/u, "");
  return canonical === text ? Uint8Array.from(binary, (character) => character.charCodeAt(0)) : null;
}

function isKey(text) {
  return decodeBase64Url(text)?.length === 32;
}

function isPositiveInteger(value) {
  return Number.isSafeInteger(value) && value > 0;
}

function matches(pattern, value) {
  return typeof value === "string" && pattern.test(value);
}

function shorten(text, limit) {
  const characters = [...text];
  return characters.length > limit ? `${characters.slice(0, limit).join("")}…` : text;
}

/** What the page may show of an invitation: never its secret, its keys or its Telegram links. */
function readInvitation(data) {
  const bytes = decodeBase64Url(data);
  if (!bytes) return null;
  let value;
  try {
    value = JSON.parse(new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes));
  } catch {
    return null;
  }
  const owner = value?.o;
  if (typeof owner !== "object" || owner === null || typeof value.n !== "string" || typeof owner.n !== "string")
    return null;
  const name = value.n.trim();
  const valid =
    matches(INVITE_ID, value.i) &&
    matches(SPACE_ID, value.s) &&
    isKey(value.k) &&
    matches(TELEGRAM_HASH, value.ls) &&
    matches(TELEGRAM_HASH, value.lf) &&
    value.ls !== value.lf &&
    isPositiveInteger(owner.u) &&
    isPositiveInteger(owner.kv) &&
    isKey(owner.p) &&
    [...owner.n].length <= MAX_OWNER_NAME &&
    name !== "" &&
    [...name].length <= MAX_SPACE_NAME &&
    !CONTROL.test(name) &&
    Number.isSafeInteger(value.x) &&
    Math.abs(value.x) <= MAX_DATE_SECONDS;
  if (!valid) return null;
  return {
    space: name,
    owner: shorten(owner.n.replace(/\p{Cc}+/gu, " ").trim(), MAX_OWNER_SHOWN),
    expiresAt: new Date(value.x * 1000),
  };
}

/**
 * Parses `location.hash` (`#v=1&d=…`). Result status: "ok" | "expired" | "missing" | "invalid" | "unsupported".
 * `ok` and `expired` carry `space`, `owner` ("" when the link has none), `expiresAt` and the clean `fragment`;
 * only `ok` carries `appLink`.
 */
export function parseInviteFragment(hash, now = new Date()) {
  const raw = typeof hash === "string" ? hash.replace(/^#/u, "") : "";
  if (raw.trim() === "") return { status: "missing" };
  if (raw.length > MAX_LINK_LENGTH) return { status: "invalid" };

  const params = new URLSearchParams(raw);
  const versions = params.getAll("v");
  const data = params.getAll("d");
  if (versions.length > 1 || data.length > 1) return { status: "invalid" };
  if (versions.length === 1 && versions[0] !== SUPPORTED_VERSION) {
    return /^\d{1,4}$/u.test(versions[0]) ? { status: "unsupported" } : { status: "invalid" };
  }
  if (data.length === 0 || data[0].trim() === "") return { status: versions.length === 1 ? "missing" : "invalid" };
  if (versions.length === 0) return { status: "invalid" };

  const fragment = `v=${SUPPORTED_VERSION}&d=${data[0]}`;
  const appLink = `bento://invite?${fragment}`;
  const invitation = appLink.length <= MAX_LINK_LENGTH ? readInvitation(data[0]) : null;
  if (!invitation) return { status: "invalid" };
  if (invitation.expiresAt <= now) return { status: "expired", ...invitation, fragment };
  return { status: "ok", ...invitation, fragment, appLink };
}
