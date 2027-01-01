// Page of a public photo link (/s/<id>#<key>, docs/api/public-links-contract.md). The photo was encrypted on the
// sender's device; the key lives in the fragment (after "#"), which browsers never send to a server. This script reads
// it locally, downloads the ciphertext from this site's /api/share/v1/links/<id>, decrypts it with WebCrypto and
// shows it. The key and the photo never leave this browser: nothing is stored or logged.

const ID = /^[0-9A-Za-z]{16}$/u;
const KEY = /^[A-Za-z0-9_-]{43}$/u;
const ENVELOPE_VERSION = 1;
const NONCE_BYTES = 12;
const AAD = new TextEncoder().encode("bento/share/v1");
/** Types a browser can show; anything else is offered as a download only. */
const SHOWABLE = ["image/jpeg", "image/png", "image/webp", "image/gif", "image/avif"];
export const REASONS = ["illegal", "abuse", "privacy", "spam"];

export const STRINGS = {
  es: {
    title: "Foto compartida",
    loading: "Descifrando la foto en tu navegador…",
    expiresDays: (n) => (n === 1 ? "Caduca mañana" : `Caduca en ${n} días`),
    expiresHours: (n) => (n === 1 ? "Caduca en 1 hora" : `Caduca en ${n} horas`),
    expiresSoon: "Caduca en unos minutos",
    copied: "Enlace copiado.",
    copyFailed: "No se pudo copiar. Copia la dirección de la barra del navegador.",
    reported: "Gracias. Revisaremos esta foto.",
    reportFailed: "No se pudo enviar la denuncia. Inténtalo de nuevo en un momento.",
    unsupported: "Tu navegador no puede mostrar este formato. Descárgala para verla.",
    problems: {
      missing: [
        "Este enlace está incompleto",
        "Falta la clave que va al final del enlace, después de «#». Pide a quien te lo envió que lo copie entero.",
      ],
      invalid: [
        "Este enlace no es válido",
        "Puede que se copiara incompleto. Pide a quien te lo envió que lo copie de nuevo desde Bento.",
      ],
      not_found: ["Esta foto ya no está", "Quien la compartió borró el enlace, o caducó hace tiempo."],
      expired: [
        "Este enlace caducó",
        "Los enlaces públicos de Bento duran unos días. Pide a quien te lo envió que cree uno nuevo.",
      ],
      removed: ["Esta foto se retiró", "Varias personas la denunciaron y no se mostrará mientras la revisamos."],
      decrypt: [
        "No se pudo abrir la foto",
        "La clave del enlace no coincide. Puede que se copiara incompleto: pide a quien te lo envió que lo copie de nuevo.",
      ],
      network: ["No se pudo descargar la foto", "Revisa tu conexión y vuelve a cargar la página."],
    },
  },
  en: {
    title: "Shared photo",
    loading: "Decrypting the photo in your browser…",
    expiresDays: (n) => (n === 1 ? "Expires tomorrow" : `Expires in ${n} days`),
    expiresHours: (n) => (n === 1 ? "Expires in 1 hour" : `Expires in ${n} hours`),
    expiresSoon: "Expires in a few minutes",
    copied: "Link copied.",
    copyFailed: "Could not copy. Copy the address from the browser bar.",
    reported: "Thank you. We will review this photo.",
    reportFailed: "The report could not be sent. Try again in a moment.",
    unsupported: "Your browser cannot show this format. Download it to see it.",
    problems: {
      missing: [
        "This link is incomplete",
        "The key that goes at the end of the link, after “#”, is missing. Ask whoever sent it to copy all of it.",
      ],
      invalid: [
        "This link is not valid",
        "It may have been copied incompletely. Ask whoever sent it to copy it again from Bento.",
      ],
      not_found: ["This photo is gone", "Whoever shared it deleted the link, or it expired a while ago."],
      expired: ["This link expired", "Bento public links last a few days. Ask whoever sent it to create a new one."],
      removed: ["This photo was taken down", "Several people reported it, and it stays hidden while we review it."],
      decrypt: [
        "The photo could not be opened",
        "The link's key does not match. It may have been copied incompletely: ask whoever sent it to copy it again.",
      ],
      network: ["The photo could not be downloaded", "Check your connection and reload the page."],
    },
  },
};

/** `/s/<id>` or `/en/s/<id>` plus `#<key>` → `{ status: "ok", id, key }`, or `{ status: "missing" | "invalid" }`. */
export function parseShareLocation(pathname, hash) {
  const id = /^(?:\/en)?\/s\/([^/]*)\/?$/u.exec(pathname)?.[1] ?? "";
  const key = (hash ?? "").replace(/^#/u, "");
  if (id === "" && key === "") return { status: "missing" };
  if (!ID.test(id)) return { status: "invalid" };
  if (key === "") return { status: "missing" };
  if (!KEY.test(key)) return { status: "invalid" };
  return { status: "ok", id, key };
}

export function decodeKey(text) {
  const base64 = text.replaceAll("-", "+").replaceAll("_", "/");
  const binary = atob(base64 + "=".repeat((4 - (base64.length % 4)) % 4));
  return Uint8Array.from(binary, (char) => char.charCodeAt(0));
}

/**
 * Opens an envelope: 1 byte version, 12 byte nonce, then AES-256-GCM over
 * `u32 big-endian header length | header JSON | file bytes`, with "bento/share/v1" as additional data.
 * Returns `{ header, file }`; throws on any mismatch.
 */
export async function openEnvelope(envelope, keyBytes, subtle = globalThis.crypto.subtle) {
  const bytes = new Uint8Array(envelope);
  if (bytes.byteLength < 1 + NONCE_BYTES + 16 + 4 || bytes[0] !== ENVELOPE_VERSION) throw new Error("envelope");
  const key = await subtle.importKey("raw", keyBytes, "AES-GCM", false, ["decrypt"]);
  const plain = new Uint8Array(
    await subtle.decrypt(
      { name: "AES-GCM", iv: bytes.subarray(1, 1 + NONCE_BYTES), additionalData: AAD },
      key,
      bytes.subarray(1 + NONCE_BYTES),
    ),
  );
  const length = new DataView(plain.buffer, plain.byteOffset, plain.byteLength).getUint32(0);
  if (4 + length > plain.byteLength) throw new Error("header");
  const header = JSON.parse(new TextDecoder().decode(plain.subarray(4, 4 + length)));
  if (header === null || typeof header !== "object") throw new Error("header");
  return { header: cleanHeader(header), file: plain.subarray(4 + length) };
}

function cleanHeader(header) {
  // No path separators or control characters in the download name.
  const name =
    typeof header.name === "string"
      ? [...header.name]
          .filter((char) => char !== "/" && char !== "\\" && char.charCodeAt(0) >= 32)
          .join("")
          .slice(0, 200)
      : "";
  const type = typeof header.type === "string" && /^[a-z]+\/[a-z0-9.+-]+$/u.test(header.type) ? header.type : "";
  const dimension = (value) => (Number.isInteger(value) && value > 0 && value < 100_000 ? value : null);
  return { name, type, width: dimension(header.width), height: dimension(header.height) };
}

export function formatSize(bytes, lang) {
  const locale = lang === "en" ? "en-US" : "es-CO";
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024)).toLocaleString(locale)} KB`;
  return `${(bytes / (1024 * 1024)).toLocaleString(locale, { maximumFractionDigits: 1 })} MB`;
}

export function formatExpiry(expiresAt, now, strings) {
  const left = Date.parse(expiresAt) - now.getTime();
  if (!Number.isFinite(left)) return "";
  const hours = Math.floor(left / 3_600_000);
  if (hours < 1) return strings.expiresSoon;
  if (hours < 24) return strings.expiresHours(hours);
  return strings.expiresDays(Math.round(hours / 24));
}

function show(doc, view) {
  for (const element of doc.querySelectorAll("[data-share-view]")) {
    element.hidden = !element.getAttribute("data-share-view").split(" ").includes(view);
  }
  doc.querySelector("[data-share]")?.setAttribute("data-share-state", view);
}

function problem(doc, strings, kind) {
  const [title, body] = strings.problems[kind] ?? strings.problems.network;
  doc.querySelector("[data-share-title]").textContent = title;
  doc.querySelector("[data-share-problem]").textContent = body;
  doc.title = `${title} · Bento`;
  show(doc, "problem");
}

/** Runs the page. `io` holds the browser pieces, so tests can pass fakes. */
export async function mountSharePage(doc, io) {
  const lang = doc.documentElement.lang === "en" ? "en" : "es";
  const strings = STRINGS[lang];
  const parsed = parseShareLocation(io.pathname, io.hash);

  // The language switch keeps the link: same id, and the key stays in the fragment.
  for (const link of doc.querySelectorAll("[data-keep-link]")) {
    const base = (link.getAttribute("href") ?? "").split("#")[0].replace(/\/s\/.*$/u, "/s/");
    link.setAttribute("href", parsed.status === "ok" ? `${base}${parsed.id}#${parsed.key}` : base);
  }
  if (parsed.status !== "ok") {
    problem(doc, strings, parsed.status);
    return parsed.status;
  }

  show(doc, "loading");
  let response;
  try {
    response = await io.fetch(`/api/share/v1/links/${parsed.id}`, {
      cache: "no-store",
      credentials: "omit",
      referrerPolicy: "no-referrer",
    });
  } catch {
    problem(doc, strings, "network");
    return "network";
  }
  if (!response.ok) {
    let code = "network";
    if (response.status === 404) code = "not_found";
    if (response.status === 410)
      code = (await response.json().catch(() => ({}))).code === "removed" ? "removed" : "expired";
    problem(doc, strings, code);
    return code;
  }

  let opened;
  try {
    opened = await openEnvelope(await response.arrayBuffer(), decodeKey(parsed.key), io.subtle);
  } catch {
    problem(doc, strings, "decrypt");
    return "decrypt";
  }

  const { header, file } = opened;
  const name = header.name || strings.title;
  const blob = new Blob([file], { type: header.type || "application/octet-stream" });
  const url = io.createObjectURL(blob);
  doc.querySelector("[data-share-title]").textContent = name;
  doc.title = `${name} · Bento`;
  const meta = [
    formatExpiry(response.headers.get("Bento-Expires-At") ?? "", io.now(), strings),
    formatSize(file.byteLength, lang),
  ];
  doc.querySelector("[data-share-meta]").textContent = meta.filter(Boolean).join(" · ");

  const download = doc.querySelector("[data-share-download]");
  download.setAttribute("href", url);
  download.setAttribute("download", header.name || "bento-photo");

  const photo = doc.createElement("img");
  photo.className = "share-photo";
  if (header.width && header.height) {
    photo.setAttribute("width", String(header.width));
    photo.setAttribute("height", String(header.height));
  }
  photo.setAttribute("alt", name);
  let shown = SHOWABLE.includes(header.type);
  if (shown) {
    photo.setAttribute("src", url);
    shown = await photo.decode().then(
      () => true,
      () => false,
    );
  }
  if (shown) doc.querySelector("[data-share-frame]").replaceChildren(photo);
  else doc.querySelector("[data-share-unsupported]").textContent = strings.unsupported;
  show(doc, shown ? "ready" : "unsupported");
  bindActions(doc, io, strings, parsed.id);
  return shown ? "ready" : "unsupported";
}

function bindActions(doc, io, strings, id) {
  const status = doc.querySelector("[data-share-status]");
  doc.querySelector("[data-share-copy]")?.addEventListener("click", async () => {
    try {
      await io.clipboard.writeText(io.href);
      status.textContent = strings.copied;
    } catch {
      status.textContent = strings.copyFailed;
    }
  });
  const send = doc.querySelector("[data-share-report-send]");
  send?.addEventListener("click", async () => {
    const reason = doc.querySelector("[data-share-reason]:checked")?.value;
    const message = doc.querySelector("[data-share-report-status]");
    if (!REASONS.includes(reason)) return;
    send.disabled = true;
    try {
      const answer = await io.fetch(`/api/share/v1/links/${id}/report`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ reason }),
        credentials: "omit",
        referrerPolicy: "no-referrer",
      });
      if (!answer.ok) throw new Error(String(answer.status));
      message.textContent = strings.reported;
      for (const input of doc.querySelectorAll("[data-share-reason]")) input.disabled = true;
    } catch {
      message.textContent = strings.reportFailed;
      send.disabled = false;
    }
  });
  for (const input of doc.querySelectorAll("[data-share-reason]")) {
    input.addEventListener("change", () => {
      if (send) send.disabled = false;
    });
  }
}

if (typeof document !== "undefined" && typeof location !== "undefined") {
  mountSharePage(document, {
    pathname: location.pathname,
    hash: location.hash,
    href: location.href,
    fetch: (...args) => globalThis.fetch(...args),
    subtle: globalThis.crypto?.subtle,
    clipboard: globalThis.navigator?.clipboard,
    createObjectURL: (blob) => URL.createObjectURL(blob),
    now: () => new Date(),
  });
}
