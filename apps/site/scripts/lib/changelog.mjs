// The release notes page (/releases/, /en/releases/) is CHANGELOG.md drawn as a stack of bento boxes: one box per
// version, laid out like the logo (what is new in the tall compartment, what changed and what was fixed in the two
// small ones). The build replaces `<!-- releases -->` in those pages with the boxes, so a release needs no site edit.

const CATEGORY_ORDER = ["Added", "Changed", "Fixed", "Security", "Deprecated", "Removed"];

const LABELS = {
  es: {
    categories: {
      Added: "Nuevo",
      Changed: "Cambió",
      Fixed: "Arreglado",
      Security: "Seguridad",
      Deprecated: "Se irá",
      Removed: "Se fue",
    },
    components: {
      Desktop: "Escritorio",
      Web: "Web",
      Android: "Android",
      CLI: "CLI",
      Backend: "Motor",
      Sync: "Sincronización",
      Relay: "Relay",
      Site: "Sitio",
    },
    unreleased: "En camino",
    unreleasedNote: "Ya está en el código y llega con la próxima versión.",
    latest: "Última",
    changes: (count) => (count === 1 ? "1 cambio" : `${count} cambios`),
    compare: "Ver el código",
    months: ["ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sept", "oct", "nov", "dic"],
  },
  en: {
    categories: {
      Added: "New",
      Changed: "Changed",
      Fixed: "Fixed",
      Security: "Security",
      Deprecated: "Deprecated",
      Removed: "Removed",
    },
    components: {
      Desktop: "Desktop",
      Web: "Web",
      Android: "Android",
      CLI: "CLI",
      Backend: "Engine",
      Sync: "Sync",
      Relay: "Relay",
      Site: "Site",
    },
    unreleased: "On the way",
    unreleasedNote: "Already in the code, shipping with the next version.",
    latest: "Latest",
    changes: (count) => (count === 1 ? "1 change" : `${count} changes`),
    compare: "See the code",
    months: ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"],
  },
};

/** Parses Keep a Changelog markdown into releases: `{ version, date, intro, categories: [{ name, items }] }`. */
export function parseChangelog(markdown) {
  const links = new Map();
  for (const match of markdown.matchAll(/^\[([^\]]+)\]:\s*(\S+)\s*$/gmu)) links.set(match[1].toLowerCase(), match[2]);

  const releases = [];
  let release = null;
  let category = null;
  let item = null;
  const flush = () => {
    if (item !== null && category !== null) category.items.push(item.trim());
    item = null;
  };

  for (const line of markdown.split("\n")) {
    const heading = line.match(/^## \[([^\]]+)\](?: - (\d{4}-\d{2}-\d{2}))?\s*$/u);
    if (heading) {
      flush();
      release = {
        version: heading[1],
        date: heading[2] ?? null,
        compare: links.get(heading[1].toLowerCase()) ?? null,
        intro: [],
        categories: [],
      };
      releases.push(release);
      category = null;
      continue;
    }
    if (release === null) continue;
    if (/^\[[^\]]+\]:/u.test(line)) {
      flush();
      continue;
    }
    const sub = line.match(/^### (.+?)\s*$/u);
    if (sub) {
      flush();
      category = { name: sub[1], items: [] };
      release.categories.push(category);
      continue;
    }
    if (line.startsWith("- ")) {
      flush();
      item = line.slice(2);
      continue;
    }
    const nested = line.match(/^\s+- (.*)$/u);
    if (item !== null && nested) {
      // A nested list keeps its own lines: "\n" separates the entry from each sub-item.
      item += `\n${nested[1]}`;
      continue;
    }
    if (item !== null && /^\s+\S/u.test(line)) {
      item += ` ${line.trim()}`;
      continue;
    }
    if (line.trim() === "") {
      flush();
      continue;
    }
    if (category === null) release.intro.push(line.trim());
  }
  flush();

  for (const entry of releases) {
    entry.categories = entry.categories
      .filter((group) => group.items.length > 0)
      .sort((a, b) => rank(a.name) - rank(b.name));
  }
  return releases.filter((entry) => entry.categories.length > 0);
}

function rank(name) {
  const index = CATEGORY_ORDER.indexOf(name);
  return index === -1 ? CATEGORY_ORDER.length : index;
}

/** The HTML that replaces `<!-- releases -->`: the version index, then one box per release, newest first. */
export function renderReleases(releases, lang) {
  const text = LABELS[lang];
  if (!text) throw new Error(`renderReleases: unknown language ${lang}`);
  const shipped = releases.filter((release) => release.date !== null);
  const latest = shipped[0]?.version ?? null;

  const index = shipped
    .map(
      (release) =>
        `<li><a href="#v${attr(release.version)}"><span class="release-index-version">${escapeHtml(release.version)}</span><span class="release-index-date">${shortDate(release.date, text)}</span></a></li>`,
    )
    .join("");

  const boxes = releases.map((release) => renderRelease(release, text, release.version === latest)).join("\n");
  return `<nav class="release-index" aria-label="${lang === "es" ? "Versiones" : "Versions"}"><ol>${index}</ol></nav>\n<div class="release-stack">\n${boxes}\n</div>`;
}

function renderRelease(release, text, isLatest) {
  const unreleased = release.date === null;
  const id = unreleased ? "en-camino" : `v${attr(release.version)}`;
  const count = release.categories.reduce((total, group) => total + group.items.length, 0);
  const title = unreleased ? text.unreleased : release.version;
  const tag = unreleased ? "" : isLatest ? `<span class="release-tag">${text.latest}</span>` : "";
  const date = unreleased
    ? `<p class="release-date">${text.unreleasedNote}</p>`
    : `<p class="release-date"><time datetime="${release.date}">${longDate(release.date, text)}</time> · ${text.changes(count)}</p>`;
  const compare =
    release.compare && !unreleased
      ? `<a class="release-compare" href="${attr(release.compare)}">${text.compare}</a>`
      : "";
  const intro = release.intro.length ? `<p class="release-intro">${inline(release.intro.join(" "), text)}</p>` : "";
  const cells = release.categories
    .map((group, position) => {
      const name = text.categories[group.name] ?? group.name;
      const items = group.items.map((item) => `<li>${entry(item, text)}</li>`).join("");
      const kind = group.name.toLowerCase();
      return `<section class="release-cell release-cell-${attr(kind)}${position === 0 ? " release-cell-lead" : ""}"><h3><span class="release-cell-dot" aria-hidden="true"></span>${escapeHtml(name)} <span class="release-cell-count">${group.items.length}</span></h3><ul>${items}</ul></section>`;
    })
    .join("");
  const layout = release.categories.length === 1 ? " release-box-single" : "";
  // The lead compartment is as tall as the small ones beside it, like the logo's tall cell.
  const rows = Math.min(5, Math.max(1, release.categories.length - 1));
  return `<article class="release${unreleased ? " release-unreleased" : ""}" id="${id}" aria-labelledby="${id}-title">
  <header class="release-lid">
    <h2 id="${id}-title"><a href="#${id}">${escapeHtml(title)}</a>${tag}</h2>
    ${date}
    ${compare}
  </header>
  ${intro}
  <div class="release-box release-rows-${rows}${layout}">${cells}</div>
</article>`;
}

/** One entry and, when it has them, its nested items. */
function entry(item, text) {
  const [first, ...subs] = item.split("\n");
  if (subs.length === 0) return inline(first, text);
  const list = subs.map((sub) => `<li>${inline(sub, text)}</li>`).join("");
  return `${inline(first, text)}<ul class="release-sub">${list}</ul>`;
}

/** Inline markdown of one entry: components in bold become tags, then `code`, **bold** and [links](url). */
function inline(markdown, text) {
  let rest = markdown;
  const components = [];
  // A leading run of bold components ("**Desktop**, **Android**: ...") becomes the entry's tags.
  const lead = rest.match(/^((?:\*\*[A-Za-z, ]+\*\*(?:,\s*|\s+and\s+)?)+)(?::\s*|\s+)/u);
  if (lead) {
    for (const match of lead[1].matchAll(/\*\*([A-Za-z, ]+)\*\*/gu)) components.push(...match[1].split(/,\s*/u));
    if (components.every((name) => name in text.components)) {
      rest = rest.slice(lead[0].length);
      rest = rest.charAt(0).toUpperCase() + rest.slice(1);
    } else {
      components.length = 0;
    }
  }
  const tags = components.length
    ? `<span class="release-tags">${components.map((name) => `<span class="release-component">${escapeHtml(text.components[name])}</span>`).join("")}</span>`
    : "";

  const pieces = [];
  const pattern = /`([^`]+)`|\*\*([^*]+)\*\*|\[([^\]]+)\]\(([^)\s]+)\)/gu;
  let last = 0;
  for (const match of rest.matchAll(pattern)) {
    pieces.push(escapeHtml(rest.slice(last, match.index)));
    if (match[1] !== undefined) pieces.push(`<code>${escapeHtml(match[1])}</code>`);
    else if (match[2] !== undefined) pieces.push(`<strong>${escapeHtml(match[2])}</strong>`);
    else pieces.push(`<a href="${attr(linkTarget(match[4]))}">${escapeHtml(match[3])}</a>`);
    last = match.index + match[0].length;
  }
  pieces.push(escapeHtml(rest.slice(last)));
  return `${tags}<span class="release-text">${pieces.join("")}</span>`;
}

/** Links in CHANGELOG.md are relative to the repository; on the site they point at GitHub. */
function linkTarget(href) {
  if (/^https?:\/\//u.test(href) || href.startsWith("#")) return href;
  return `https://github.com/invrnt/bento/blob/main/${href.replace(/^\.\//u, "")}`;
}

function longDate(iso, text) {
  const [year, month, day] = iso.split("-").map(Number);
  return text === LABELS.es
    ? `${day} de ${text.months[month - 1]} de ${year}`
    : `${text.months[month - 1]} ${day}, ${year}`;
}

function shortDate(iso, text) {
  const [, month, day] = iso.split("-").map(Number);
  return text === LABELS.es ? `${day} ${text.months[month - 1]}` : `${text.months[month - 1]} ${day}`;
}

function escapeHtml(value) {
  return value.replace(/&/gu, "&amp;").replace(/</gu, "&lt;").replace(/>/gu, "&gt;");
}

function attr(value) {
  return escapeHtml(value).replace(/"/gu, "&quot;");
}
