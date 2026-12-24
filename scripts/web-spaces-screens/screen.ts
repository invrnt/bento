/** One browser window of a person, and the record of what it showed: screenshots, console errors, failed requests. */

import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { Browser, BrowserContext, Locator, Page } from "playwright";
import { type Locale, type MessageKey, pattern, text } from "./texts";

export interface Variant {
  theme: "light" | "dark";
  locale: Locale;
  width: number;
  height: number;
}

export const base: Variant = { height: 800, locale: "es", theme: "light", width: 1280 };
export const variants: Variant[] = [
  base,
  { ...base, theme: "dark" },
  { ...base, height: 844, width: 390 },
  { ...base, locale: "en" },
];

/** How long a step may take to appear; admissions and syncs pass their own. */
const patienceMs = 20_000;

interface Shot {
  file: string;
  scenario: string;
  person: string;
  viewport: string;
  theme: string;
  locale: string;
  path: string;
  /** Since the screenshot before this one in the same window. */
  consoleErrors: string[];
  failedRequests: string[];
  /** Texts cut with an ellipsis, and whether the page can be scrolled sideways. */
  truncated: string[];
  overflowsSideways: boolean;
}

export interface FocusCheck {
  scenario: string;
  dialog: string;
  /** What had the focus when the dialog opened. */
  focused: string;
  focusInside: boolean;
  /** Tab and Shift+Tab never left the dialog. */
  trapped: boolean;
  closedWithEscape: boolean;
  /** What had it after Escape. */
  returnedTo: string;
  returned: boolean;
}

/** The link of an invitation is a secret, also in a log about a fake cloud. */
const redact = (value: string) => value.replace(/([?#&]d=)[^&\s"']+/g, "$1…").slice(0, 400);

export class Recorder {
  readonly shots: Shot[] = [];
  readonly focus: FocusCheck[] = [];
  readonly failures: { scenario: string; error: string; file: string | null }[] = [];
  readonly notCaptured: { scenario: string; reason: string }[] = [];
  scenario = "start";
  private count = 0;

  constructor(
    readonly out: string,
    readonly story: string,
  ) {
    mkdirSync(out, { recursive: true });
  }

  /** The same number for every variant of a screen, in the order of the story. */
  number(name: string): string {
    this.count += 1;
    return `${this.story}-${String(this.count).padStart(2, "0")}-${name}`;
  }

  save(): void {
    const { failures, focus, notCaptured, shots } = this;
    const sorted = [...shots].sort((a, b) => a.file.localeCompare(b.file));
    writeFileSync(
      join(this.out, `index-${this.story}.json`),
      `${JSON.stringify({ failures, focus, notCaptured, shots: sorted }, null, 2)}\n`,
    );
  }
}

export class Screen {
  private consoleErrors: string[] = [];
  private failedRequests: string[] = [];

  private constructor(
    readonly recorder: Recorder,
    readonly person: string,
    readonly variant: Variant,
    readonly url: string,
    readonly context: BrowserContext,
    readonly page: Page,
  ) {
    page.setDefaultTimeout(patienceMs);
    page.on("pageerror", (error) => this.consoleErrors.push(redact(`uncaught: ${error.message}`)));
    page.on("console", (message) => {
      if (message.type() === "error") this.consoleErrors.push(redact(message.text()));
    });
    page.on("requestfailed", (request) => {
      const reason = request.failure()?.errorText ?? "failed";
      // Leaving a page ends what it was still asking for.
      if (reason !== "net::ERR_ABORTED")
        this.failedRequests.push(redact(`${request.method()} ${request.url()} ${reason}`));
    });
    page.on("response", (response) => {
      if (response.status() < 400) return;
      const path = new URL(response.url()).pathname;
      this.failedRequests.push(redact(`${response.request().method()} ${path} ${response.status()}`));
    });
  }

  static async open(
    browser: Browser,
    recorder: Recorder,
    person: string,
    url: string,
    variant: Variant,
  ): Promise<Screen> {
    const mobile = variant.width < 600;
    const context = await browser.newContext({
      colorScheme: variant.theme,
      deviceScaleFactor: mobile ? 2 : 1,
      hasTouch: mobile,
      isMobile: mobile,
      locale: variant.locale === "es" ? "es-ES" : "en-US",
      permissions: ["clipboard-read", "clipboard-write"],
      timezoneId: "UTC",
      viewport: { height: variant.height, width: variant.width },
    });
    await context.addInitScript(
      ([locale, theme]) => {
        if (window.location.protocol === "about:") return;
        window.localStorage.setItem("bento.locale", locale as string);
        window.localStorage.setItem("bento:theme", theme as string);
      },
      [variant.locale, variant.theme],
    );
    return new Screen(recorder, person, variant, url, context, await context.newPage());
  }

  get mobile(): boolean {
    return this.variant.width < 600;
  }

  t(key: MessageKey, params?: Record<string, string | number>): string {
    return text(this.variant.locale, key, params);
  }

  async goto(path: string): Promise<void> {
    // A new document also when only the fragment changes.
    await this.page.goto("about:blank");
    await this.page.goto(`${this.url}${path}`);
  }

  /** Waits for the text of `key` on screen. */
  async see(key: MessageKey, params?: Record<string, string | number>, timeout = patienceMs): Promise<Locator> {
    const found = this.page
      .getByText(params ? this.t(key, params) : pattern(this.variant.locale, key))
      .filter({ visible: true });
    await found.first().waitFor({ timeout });
    return found.first();
  }

  button(key: MessageKey, params?: Record<string, string | number>): Locator {
    return this.page
      .getByRole("button", { exact: true, name: this.t(key, params) })
      .filter({ visible: true })
      .first();
  }

  /** A button of the dialog on screen. */
  dialogButton(key: MessageKey, params?: Record<string, string | number>): Locator {
    return this.dialog.getByRole("button", { exact: true, name: this.t(key, params) }).last();
  }

  get dialog(): Locator {
    return this.page.getByRole("dialog").last();
  }

  menuItem(key: MessageKey, params?: Record<string, string | number>): Locator {
    return this.page.getByRole("menuitem", { name: this.t(key, params) }).first();
  }

  get switcher(): Locator {
    return this.page.getByRole("button", { name: pattern(this.variant.locale, "spaces.switcher.label") });
  }

  async openSwitcher(): Promise<void> {
    if (this.mobile) await this.button("shell.openMenu").click();
    await this.switcher.click();
    await this.page.getByRole("menu", { name: this.t("spaces.menu.label") }).waitFor();
  }

  /** Waits for the fonts, the images on screen and the fades. */
  private async settle(): Promise<void> {
    await this.page.evaluate(async () => {
      await document.fonts.ready;
      const visible = (image: HTMLImageElement) => image.getBoundingClientRect().width > 0;
      const deadline = Date.now() + 5_000;
      while (Date.now() < deadline && [...document.images].some((image) => visible(image) && !image.complete)) {
        await new Promise((done) => setTimeout(done, 100));
      }
      // The fade of what has just loaded.
      await new Promise((done) => setTimeout(done, 350));
    });
  }

  /** `passing` does not wait for the images of the page: for a state that is about to end. */
  async shot(name: string, passing = false): Promise<void> {
    if (!passing) await this.settle();
    const { height, locale, theme, width } = this.variant;
    const file = `${name}.${locale}-${theme}-${width}x${height}.png`;
    if (passing) await this.page.screenshot({ animations: "disabled", path: join(this.recorder.out, file) });
    const cut = await this.page.evaluate(() => {
      const texts: string[] = [];
      for (const element of document.querySelectorAll<HTMLElement>("body *")) {
        if (element.scrollWidth <= element.clientWidth + 1 || element.clientWidth === 0) continue;
        if (getComputedStyle(element).textOverflow !== "ellipsis") continue;
        const content = element.textContent?.trim();
        if (content) texts.push(content.slice(0, 160));
      }
      const root = document.documentElement;
      return { sideways: root.scrollWidth > root.clientWidth, texts: [...new Set(texts)] };
    });
    if (!passing) await this.page.screenshot({ animations: "disabled", path: join(this.recorder.out, file) });
    this.recorder.shots.push({
      consoleErrors: this.consoleErrors.splice(0),
      failedRequests: this.failedRequests.splice(0),
      file,
      locale,
      overflowsSideways: cut.sideways,
      path: new URL(this.page.url()).pathname,
      person: this.person,
      scenario: this.recorder.scenario,
      theme,
      truncated: cut.texts,
      viewport: `${width}x${height}`,
    });
  }

  /**
   * With a dialog just opened from `opener`: the focus is inside, Tab stays inside, Escape closes it and gives the
   * focus back. Only written down, so one problem does not hide the rest.
   */
  async checkDialogFocus(name: string, opener: Locator): Promise<void> {
    const { dialog, page } = this;
    await dialog.waitFor();
    const inside = () => page.evaluate(() => Boolean(document.activeElement?.closest('[role="dialog"]')));
    const focusInside = await inside();
    const focused = await this.focused();
    let trapped = true;
    for (const key of [...Array(12).fill("Tab"), ...Array(3).fill("Shift+Tab")]) {
      await page.keyboard.press(key);
      trapped &&= await inside();
    }
    await page.keyboard.press("Escape");
    const closedWithEscape = await dialog
      .waitFor({ state: "detached", timeout: 3_000 })
      .then(() => true)
      .catch(() => false);
    const returned = await opener.evaluate((element) => element.contains(document.activeElement)).catch(() => false);
    this.recorder.focus.push({
      closedWithEscape,
      dialog: name,
      focused,
      focusInside,
      returned,
      returnedTo: await this.focused(),
      scenario: this.recorder.scenario,
      trapped,
    });
    if (!closedWithEscape) await dialog.getByRole("button").first().click();
  }

  private focused(): Promise<string> {
    return this.page.evaluate(() => {
      const element = document.activeElement;
      if (!element || element === document.body) return "body";
      const label = element.getAttribute("aria-label") ?? element.textContent?.trim() ?? "";
      return `${element.tagName.toLowerCase()} «${label.slice(0, 80)}»`;
    });
  }

  async close(): Promise<void> {
    await this.context.close();
  }
}
