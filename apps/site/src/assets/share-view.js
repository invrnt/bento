// Page of a public link (/s/<id>#<key>, docs/api/public-links-contract.md): one photo, one video or an album. Everything
// was encrypted on the sender's device; the key lives in the fragment (after "#"), which browsers never send to a
// server. This script reads it locally, downloads the ciphertext from this site's /api/share/v1/links/<id> (and, for a
// video or an album, its parts), decrypts it with WebCrypto and shows it. The key and the files never leave this
// browser: nothing is stored or logged.

const ID = /^[0-9A-Za-z]{16}$/u;
const KEY = /^[A-Za-z0-9_-]{43}$/u;
const ENVELOPE_VERSION = 1;
const NONCE_BYTES = 12;
const AAD = new TextEncoder().encode("bento/share/v1");
/** Types a browser can show; anything else is offered as a download only. */
const SHOWABLE = ["image/jpeg", "image/png", "image/webp", "image/gif", "image/avif"];
/** Video types the engine sends (it re-encodes to H.264 MP4); a browser that cannot play one offers the download. */
const PLAYABLE = ["video/mp4", "video/webm"];
/** Items of an album that load at once. */
const TILE_CONCURRENCY = 4;
/** Items and parts one manifest may name (the server takes at most 256 parts). */
const MAX_ITEMS = 50;
const MAX_PARTS = 256;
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
    unsupportedVideo: "Tu navegador no puede reproducir este video. Descárgalo para verlo.",
    albumTitle: "Álbum compartido",
    videoTitle: "Video compartido",
    loadingPhoto: "Descifrando la foto en tu navegador…",
    loadingAlbum: "Descifrando el álbum en tu navegador…",
    loadingVideo: (percent) => `Descifrando el video en tu navegador… ${percent} %`,
    photos: (n) => (n === 1 ? "1 foto" : `${n} fotos`),
    videos: (n) => (n === 1 ? "1 video" : `${n} videos`),
    reportPhoto: "Denunciar esta foto",
    reportAlbum: "Denunciar este álbum",
    reportVideo: "Denunciar este video",
    close: "Cerrar",
    previous: "Anterior",
    next: "Siguiente",
    download: "Descargar",
    position: (index, total) => `${index} de ${total}`,
    itemFailed: "No se pudo abrir",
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
      pending: [
        "Este enlace aún se está subiendo",
        "Quien lo compartió todavía está enviando los archivos. Vuelve a cargar la página en un momento.",
      ],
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
    unsupportedVideo: "Your browser cannot play this video. Download it to watch it.",
    albumTitle: "Shared album",
    videoTitle: "Shared video",
    loadingPhoto: "Decrypting the photo in your browser…",
    loadingAlbum: "Decrypting the album in your browser…",
    loadingVideo: (percent) => `Decrypting the video in your browser… ${percent}%`,
    photos: (n) => (n === 1 ? "1 photo" : `${n} photos`),
    videos: (n) => (n === 1 ? "1 video" : `${n} videos`),
    reportPhoto: "Report this photo",
    reportAlbum: "Report this album",
    reportVideo: "Report this video",
    close: "Close",
    previous: "Previous",
    next: "Next",
    download: "Download",
    position: (index, total) => `${index} of ${total}`,
    itemFailed: "Could not open",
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
      pending: [
        "This link is still uploading",
        "Whoever shared it is still sending the files. Reload the page in a moment.",
      ],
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
  return { header: cleanHeader(header), raw: header, file: plain.subarray(4 + length) };
}

/** No path separators or control characters in a name shown or used as a download name. */
const cleanName = (value) =>
  typeof value === "string"
    ? [...value]
        .filter((char) => char !== "/" && char !== "\\" && char.charCodeAt(0) >= 32)
        .join("")
        .slice(0, 200)
    : "";
const cleanType = (value) => (typeof value === "string" && /^[a-z]+\/[a-z0-9.+-]+$/u.test(value) ? value : "");
const dimension = (value) => (Number.isInteger(value) && value > 0 && value < 100_000 ? value : null);

function cleanHeader(header) {
  return {
    name: cleanName(header.name),
    type: cleanType(header.type),
    width: dimension(header.width),
    height: dimension(header.height),
  };
}

/**
 * The manifest of a multi-part link (part 0): `{ title, items: [{ name, type, width, height, durationMs, size,
 * parts, poster }] }`, with every part number checked against the link's part count. Null when it is not one.
 */
export function cleanManifest(raw, partCount) {
  if (raw?.v !== 2 || !Array.isArray(raw.items)) return null;
  const isPart = (value) => Number.isInteger(value) && value > 0 && value < Math.min(partCount, MAX_PARTS);
  const items = [];
  for (const item of raw.items.slice(0, MAX_ITEMS)) {
    if (!item || typeof item !== "object" || !Array.isArray(item.parts)) continue;
    const parts = item.parts.filter(isPart);
    if (parts.length === 0 || parts.length !== item.parts.length) continue;
    const durationMs = Number.isInteger(item.duration_ms) && item.duration_ms > 0 ? item.duration_ms : null;
    const size = Number.isInteger(item.size) && item.size > 0 ? item.size : null;
    items.push({
      ...cleanHeader(item),
      durationMs,
      size,
      parts,
      poster: isPart(item.poster) ? item.poster : null,
    });
  }
  if (items.length === 0) return null;
  return { title: cleanName(raw.title), items };
}

export const isVideo = (item) => item.type.startsWith("video/");

/** `83_000` → "1:23"; an hour or more → "1:02:03". */
export function formatDuration(ms) {
  const total = Math.max(0, Math.round(ms / 1000));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = String(total % 60).padStart(2, "0");
  return hours > 0 ? `${hours}:${String(minutes).padStart(2, "0")}:${seconds}` : `${minutes}:${seconds}`;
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
    if (response.status === 404)
      code = (await response.json().catch(() => ({}))).code === "pending" ? "pending" : "not_found";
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

  const partCount = Number(response.headers.get("Bento-Parts") ?? "0");
  if (partCount > 0) {
    const manifest = cleanManifest(opened.raw, partCount);
    if (!manifest) {
      problem(doc, strings, "decrypt");
      return "decrypt";
    }
    const context = { doc, io, strings, lang, id: parsed.id, keyBytes: decodeKey(parsed.key), response };
    return manifest.items.length === 1 ? mountSingle(context, manifest) : mountAlbum(context, manifest);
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

/** Downloads and decrypts one part: the file bytes of its envelope. */
async function fetchPart(context, part) {
  const response = await context.io.fetch(`/api/share/v1/links/${context.id}/parts/${part}`, {
    cache: "no-store",
    credentials: "omit",
    referrerPolicy: "no-referrer",
  });
  if (!response.ok) throw new Error(String(response.status));
  return (await openEnvelope(await response.arrayBuffer(), context.keyBytes, context.io.subtle)).file;
}

/** The whole file of an item, chunk by chunk, as a blob URL. `progress(0..1)` after each chunk. */
async function loadItem(context, item, progress = () => {}) {
  const chunks = [];
  for (const [index, part] of item.parts.entries()) {
    chunks.push(await fetchPart(context, part));
    progress((index + 1) / item.parts.length);
  }
  return context.io.createObjectURL(new Blob(chunks, { type: item.type || "application/octet-stream" }));
}

async function loadPoster(context, item) {
  if (item.poster === null) return null;
  const poster = await fetchPart(context, item.poster);
  return context.io.createObjectURL(new Blob([poster], { type: "image/jpeg" }));
}

const totalSize = (items) =>
  items.every((item) => item.size !== null) ? items.reduce((sum, item) => sum + item.size, 0) : null;

function setMeta(context, parts) {
  const { doc, io, strings, response } = context;
  const meta = [formatExpiry(response.headers.get("Bento-Expires-At") ?? "", io.now(), strings), ...parts];
  doc.querySelector("[data-share-meta]").textContent = meta.filter(Boolean).join(" · ");
}

function setTitle(doc, name) {
  doc.querySelector("[data-share-title]").textContent = name;
  doc.title = `${name} · Bento`;
}

function setReportLabel(doc, text) {
  const label = doc.querySelector("[data-share-report-label]");
  if (label) label.textContent = text;
}

/** An <img> for a photo or a poster, with its layout reserved. */
function picture(doc, item, className, url) {
  const image = doc.createElement("img");
  image.className = className;
  if (item.width && item.height) {
    image.setAttribute("width", String(item.width));
    image.setAttribute("height", String(item.height));
  }
  image.setAttribute("alt", item.name);
  if (url) image.setAttribute("src", url);
  return image;
}

function player(doc, item, poster) {
  const video = doc.createElement("video");
  video.className = "share-video";
  video.controls = true;
  video.playsInline = true;
  video.preload = "metadata";
  video.setAttribute("playsinline", "");
  if (item.width && item.height) {
    video.setAttribute("width", String(item.width));
    video.setAttribute("height", String(item.height));
  }
  if (poster) video.setAttribute("poster", poster);
  video.setAttribute("aria-label", item.name);
  return video;
}

/** Whether the browser can show the item once loaded into `element`. */
function canShow(item, element) {
  if (isVideo(item)) {
    return PLAYABLE.includes(item.type) && (element.canPlayType?.(item.type) ?? "") !== "";
  }
  return SHOWABLE.includes(item.type);
}

/** A link with one item of a manifest: a video (or a photo sent in parts). */
async function mountSingle(context, manifest) {
  const { doc, strings, lang } = context;
  const [item] = manifest.items;
  const video = isVideo(item);
  const name = manifest.title || item.name || (video ? strings.videoTitle : strings.title);
  setTitle(doc, name);
  setReportLabel(doc, video ? strings.reportVideo : strings.reportPhoto);
  const loading = doc.querySelector("[data-share-loading-text]");
  if (loading) loading.textContent = video ? strings.loadingVideo(0) : strings.loadingPhoto;

  let url;
  let poster = null;
  try {
    if (video) poster = await loadPoster(context, item).catch(() => null);
    url = await loadItem(context, item, (done) => {
      if (video && loading) loading.textContent = strings.loadingVideo(Math.round(done * 100));
    });
  } catch {
    problem(doc, strings, "decrypt");
    return "decrypt";
  }
  setMeta(context, [
    video && item.durationMs ? formatDuration(item.durationMs) : "",
    item.size ? formatSize(item.size, lang) : "",
  ]);
  const download = doc.querySelector("[data-share-download]");
  download.setAttribute("href", url);
  download.setAttribute("download", item.name || (video ? "bento-video.mp4" : "bento-photo"));

  const element = video ? player(doc, item, poster) : picture(doc, item, "share-photo", null);
  let shown = canShow(item, element);
  if (shown) {
    element.setAttribute("src", url);
    if (!video)
      shown = await element.decode().then(
        () => true,
        () => false,
      );
  }
  if (shown) doc.querySelector("[data-share-frame]").replaceChildren(element);
  else
    doc.querySelector("[data-share-unsupported]").textContent = video ? strings.unsupportedVideo : strings.unsupported;
  show(doc, shown ? "ready" : "unsupported");
  bindActions(doc, context.io, strings, context.id);
  return shown ? "ready" : "unsupported";
}

/** A link with several items: a grid of tiles that open in a viewer. */
async function mountAlbum(context, manifest) {
  const { doc, strings, lang } = context;
  const { items } = manifest;
  setTitle(doc, manifest.title || strings.albumTitle);
  setReportLabel(doc, strings.reportAlbum);
  const videos = items.filter(isVideo).length;
  const size = totalSize(items);
  setMeta(context, [
    items.length - videos > 0 ? strings.photos(items.length - videos) : "",
    videos > 0 ? strings.videos(videos) : "",
    size ? formatSize(size, lang) : "",
  ]);
  // One download per item, from the viewer.
  doc.querySelector("[data-share-download]")?.setAttribute("hidden", "");

  // What each item shows in its tile (photo or poster) and, once opened, its whole file.
  const thumbs = items.map(() => null);
  const files = items.map(() => null);
  const grid = doc.createElement("ul");
  grid.className = "share-grid";
  const tiles = items.map((item, index) => {
    const cell = doc.createElement("li");
    const tile = doc.createElement("button");
    tile.type = "button";
    tile.className = "share-tile";
    tile.setAttribute("data-share-tile", String(index));
    tile.setAttribute("aria-label", item.name || strings.position(index + 1, items.length));
    if (isVideo(item)) {
      const badge = doc.createElement("span");
      badge.className = "share-tile-badge";
      badge.textContent = item.durationMs ? formatDuration(item.durationMs) : strings.videos(1);
      tile.append(badge);
    }
    tile.addEventListener("click", () => viewer.open(index));
    cell.append(tile);
    grid.append(cell);
    return tile;
  });

  const viewer = albumViewer(context, items, thumbs, files);
  doc.querySelector("[data-share-frame]").replaceChildren(grid);
  show(doc, "ready");
  doc.querySelector("[data-share]")?.setAttribute("data-share-kind", "album");
  bindActions(doc, context.io, strings, context.id);

  // Photos load whole (they are previews already); videos load only their poster until opened.
  let next = 0;
  let failed = 0;
  const worker = async () => {
    while (next < items.length) {
      const index = next;
      next += 1;
      const item = items[index];
      try {
        const url = isVideo(item) ? await loadPoster(context, item) : await loadItem(context, item);
        if (!isVideo(item)) files[index] = url;
        thumbs[index] = url;
        if (url) tiles[index].prepend(picture(doc, item, "share-tile-image", url));
      } catch {
        failed += 1;
        tiles[index].classList.add("share-tile-failed");
        tiles[index].setAttribute("title", strings.itemFailed);
      }
    }
  };
  await Promise.all(Array.from({ length: Math.min(TILE_CONCURRENCY, items.length) }, worker));
  // Every item failing means the key is wrong, not the network.
  if (failed === items.length) {
    problem(doc, strings, "decrypt");
    return "decrypt";
  }
  return "ready";
}

/** The full-screen viewer of an album: one item at a time, with previous, next, download and close. */
function albumViewer(context, items, thumbs, files) {
  const { doc, strings } = context;
  const dialog = doc.createElement("dialog");
  dialog.className = "share-viewer";
  dialog.setAttribute("aria-label", strings.albumTitle);
  const bar = doc.createElement("div");
  bar.className = "share-viewer-bar";
  const caption = doc.createElement("p");
  caption.className = "share-viewer-caption";
  const download = doc.createElement("a");
  download.className = "button button-secondary button-sm";
  download.textContent = strings.download;
  const close = iconButton(doc, "share-viewer-close", strings.close, "M18 6 6 18M6 6l12 12");
  const stage = doc.createElement("div");
  stage.className = "share-viewer-stage";
  const previous = iconButton(doc, "share-viewer-previous", strings.previous, "m15 18-6-6 6-6");
  const next = iconButton(doc, "share-viewer-next", strings.next, "m9 18 6-6-6-6");
  bar.append(caption, download, close);
  dialog.append(bar, stage, previous, next);
  doc.body.append(dialog);

  let current = 0;
  let token = 0;
  const render = async () => {
    const mine = ++token;
    const item = items[current];
    caption.textContent = `${strings.position(current + 1, items.length)} · ${item.name}`;
    previous.disabled = current === 0;
    next.disabled = current === items.length - 1;
    download.removeAttribute("href");
    download.setAttribute("download", item.name || "bento");
    const video = isVideo(item);
    if (!files[current]) {
      const loading = doc.createElement("div");
      loading.className = "share-loading";
      const spinner = doc.createElement("span");
      spinner.className = "share-spinner";
      const text = doc.createElement("span");
      text.textContent = video ? strings.loadingVideo(0) : strings.loadingPhoto;
      loading.append(spinner, text);
      stage.replaceChildren(loading);
      const index = current;
      try {
        files[index] = await loadItem(context, item, (done) => {
          if (video) text.textContent = strings.loadingVideo(Math.round(done * 100));
        });
      } catch {
        if (mine === token) stage.replaceChildren(message(doc, strings.itemFailed));
        return;
      }
    }
    if (mine !== token) return;
    download.setAttribute("href", files[current]);
    const element = video ? player(doc, item, thumbs[current]) : picture(doc, item, "share-viewer-photo", null);
    if (canShow(item, element)) {
      element.setAttribute("src", files[current]);
      stage.replaceChildren(element);
    } else {
      stage.replaceChildren(message(doc, video ? strings.unsupportedVideo : strings.unsupported));
    }
  };
  const go = (step) => {
    const target = current + step;
    if (target < 0 || target >= items.length) return;
    current = target;
    render();
  };
  previous.addEventListener("click", () => go(-1));
  next.addEventListener("click", () => go(1));
  close.addEventListener("click", () => dialog.close());
  dialog.addEventListener("keydown", (event) => {
    if (event.key === "ArrowLeft") go(-1);
    if (event.key === "ArrowRight") go(1);
  });
  // Leaving the viewer stops a video that was playing.
  dialog.addEventListener("close", () => {
    token += 1;
    stage.replaceChildren();
  });
  return {
    open(index) {
      current = index;
      if (!dialog.open) dialog.showModal?.();
      render();
    },
  };
}

function iconButton(doc, className, label, path) {
  const button = doc.createElement("button");
  button.type = "button";
  button.className = `share-viewer-button ${className}`;
  button.setAttribute("aria-label", label);
  // The SVG namespace, taken from the page's logo so this script names no URL.
  const svgNs = doc.querySelector("svg")?.namespaceURI;
  const svg = doc.createElementNS(svgNs, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("class", "icon");
  svg.setAttribute("aria-hidden", "true");
  const line = doc.createElementNS(svgNs, "path");
  line.setAttribute("d", path);
  svg.append(line);
  button.append(svg);
  return button;
}

function message(doc, text) {
  const paragraph = doc.createElement("p");
  paragraph.className = "share-unsupported";
  paragraph.textContent = text;
  return paragraph;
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
