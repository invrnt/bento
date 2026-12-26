// Bento Cloud waitlist: a Cloudflare Pages Function that receives the plain HTML form on /cloud/ and /en/cloud/
// and stores the address in the WAITLIST_DB D1 database. No JavaScript runs on the page: the browser posts the
// form and this handler answers with a 303 back to the page, where CSS shows the #ok or #error message.
// It stores only what the privacy policy lists: email, plan of interest, page language and the date. No IP address.

/** Plan ids the form may send (personal = Cloud 200 GB, plus = Cloud 1 TB). Change them together with the radio buttons on both /cloud/ pages. */
export const PLANS = ["personal", "plus", "family", "team", "undecided"];

const LANGS = { es: "/cloud/", en: "/en/cloud/" };
const MAX_EMAIL = 254;
// Deliberately simple: one @, no spaces, a dot in the domain. Real validation is the confirmation we send later.
const EMAIL = /^[^\s@]+@[^\s@]+\.[^\s@]+$/u;

/**
 * Validates the posted form. Returns `{ lang, entry }` for a real signup, `{ lang, entry: null }` for a bot that
 * filled the hidden field (answered like a success so it learns nothing), or `{ lang, error }`.
 */
export function parseSubmission(form) {
  const lang = form.get("lang") === "en" ? "en" : "es";
  if ((form.get("website") ?? "") !== "") return { lang, entry: null };
  const email = String(form.get("email") ?? "")
    .trim()
    .toLowerCase();
  const plan = String(form.get("plan") ?? "undecided");
  if (email.length > MAX_EMAIL || !EMAIL.test(email)) return { lang, error: "email" };
  if (!PLANS.includes(plan)) return { lang, error: "plan" };
  if (form.get("consent") !== "yes") return { lang, error: "consent" };
  return { lang, entry: { email, plan, lang } };
}

function back(request, lang, fragment) {
  return new Response(null, {
    status: 303,
    headers: { Location: new URL(`${LANGS[lang]}#${fragment}`, request.url).toString(), "Cache-Control": "no-store" },
  });
}

/** Same-origin posts only: the form lives on this site, and browsers send Origin on every POST. */
function sameOrigin(request) {
  const origin = request.headers.get("Origin");
  return origin !== null && origin === new URL(request.url).origin;
}

export async function onRequestPost({ request, env }) {
  if (!sameOrigin(request)) return new Response("Forbidden", { status: 403 });
  const type = request.headers.get("Content-Type") ?? "";
  if (!type.startsWith("application/x-www-form-urlencoded")) return new Response("Unsupported", { status: 415 });

  let form;
  try {
    form = await request.formData();
  } catch {
    return back(request, "es", "error");
  }
  const { lang, entry, error } = parseSubmission(form);
  if (error) return back(request, lang, "error");
  if (entry === null) return back(request, lang, "ok");
  if (!env.WAITLIST_DB) return back(request, lang, "error");

  try {
    // Signing up twice keeps the first date and updates the plan; the answer never says whether you were listed.
    await env.WAITLIST_DB.prepare(
      "INSERT INTO waitlist (email, plan, lang, created_at) VALUES (?1, ?2, ?3, ?4) " +
        "ON CONFLICT (email) DO UPDATE SET plan = excluded.plan, lang = excluded.lang",
    )
      .bind(entry.email, entry.plan, entry.lang, new Date().toISOString())
      .run();
  } catch {
    return back(request, lang, "error");
  }
  return back(request, lang, "ok");
}
