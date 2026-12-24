import { afterAll, beforeEach, describe, expect, test } from "bun:test";
import { chmodSync, mkdirSync, mkdtempSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { bigFileBytes, drawPicture } from "./files";
import { apiError } from "./fleet";
import { readLogLine } from "./logs";
import { checkRoot, parseOptions, Refused, readPassword, telegramApplication } from "./options";
import { questions } from "./questions";
import { renderReport, writeReport } from "./report";
import { errorName, forgetLearned, learn, sanitize } from "./sanitize";
import { followSignIn, qrPage, type SignInPort } from "./signin";
import { Store } from "./state";

const root = mkdtempSync(join(tmpdir(), "spaces-real-telegram-"));
afterAll(() => rmSync(root, { force: true, recursive: true }));
beforeEach(forgetLearned);

describe("sanitize", () => {
  const secret = "Zm9vYmFyYmF6cXV4Zm9vYmFyYmF6cXV4";

  test.each([
    `bento://invite?v=1&d=${secret}`,
    `https://bento.example/invite#v=1&d=${secret}`,
    "tg://login?token=abc",
    "https://t.me/+AbCdEf12345",
    "t.me/joinchat/AbCdEf",
    "+57 300 000 0001",
    "777000001",
    "-1001234567890",
    "spc_AbCdEf-123456",
    "🐙🌵",
    "@somebody",
    secret,
  ])("hides %s", (value) => {
    const clean = sanitize(`before ${value} after`);
    expect(clean).not.toContain(value);
    expect(clean).toMatch(/^before <\w+> after$/);
  });

  test("keeps the fixed text of the report", () => {
    for (const { asks, id, otherwise } of questions) {
      for (const text of [id, asks, otherwise]) expect(sanitize(text)).toBe(text);
    }
  });

  test("hides what it learned, whole words only", () => {
    learn("Ana María", 42, "Ruiz");
    expect(sanitize("Ana María and Ruizito, Ruiz")).toBe("<private> and Ruizito, <private>");
  });

  test("keeps names of errors, times and sizes", () => {
    const text = "FRESH_RESET_AUTHORISATION_FORBIDDEN, space_readmission_unconfirmed: 12.5 s, 20 MB, 2026-12-24";
    expect(sanitize(text)).toBe(text);
    expect(errorName("CHANNEL_PRIVATE")).toBe("CHANNEL_PRIVATE");
    expect(errorName("a sentence with a name")).toBe("other");
  });
});

describe("options", () => {
  test("never takes a password on the command line, nor repeats it", () => {
    for (const argv of [
      ["signin", "--root", root, "--password", "hunter2"],
      ["signin", "--root", root, "--password-file", "hunter2"],
    ]) {
      const failure = (() => {
        try {
          parseOptions(argv);
          return "";
        } catch (error) {
          return (error as Error).message;
        }
      })();
      expect(failure).not.toBe("");
      expect(failure).not.toContain("hunter2");
    }
  });

  test("refuses the places of somebody's Bento", () => {
    const home = join(root, "home");
    const usual = join(home, ".config", "Bento");
    mkdirSync(join(usual, "bento-data", "db"), { recursive: true });
    symlinkSync(usual, join(home, "link"));
    const check =
      (path: string, environ = {}) =>
      () =>
        checkRoot(path, environ, home);
    expect(check(usual)).toThrow(Refused);
    expect(check(join(usual, "bento-data", "test"))).toThrow(Refused);
    expect(check(join(home, "link", "test"))).toThrow(Refused);
    expect(check(join(home, ".config"))).toThrow(Refused);
    expect(check(home)).toThrow(Refused);
    expect(check(join(home, "mine", "test"), { DATA_DIR: join(home, "mine") })).toThrow(Refused);
    expect(check(join(home, "spaces-test"))).not.toThrow();
  });

  test("refuses the inside of any Bento data directory and a directory with other files", () => {
    const other = join(root, "other");
    mkdirSync(join(other, "db"), { recursive: true });
    writeFileSync(join(other, "db", "bento.sqlite3"), "");
    expect(() => checkRoot(join(other, "x"), {}, "/nobody")).toThrow(Refused);
    const full = join(root, "full");
    mkdirSync(full);
    writeFileSync(join(full, "notes.txt"), "");
    expect(() => checkRoot(full, {}, "/nobody")).toThrow(Refused);
  });

  test("reads secrets only from private files", () => {
    const path = join(root, "password");
    writeFileSync(path, " two words \n", { mode: 0o600 });
    expect(readPassword(path)).toBe(" two words ");
    chmodSync(path, 0o644);
    expect(() => readPassword(path)).toThrow("chmod 600");
  });

  test("needs a Telegram application", () => {
    const hash = "0123456789abcdef0123456789abcdef";
    expect(() => telegramApplication(null, {})).toThrow("BENTO_TELEGRAM_API_ID");
    const path = join(root, "telegram.env");
    writeFileSync(path, `BENTO_TELEGRAM_API_ID=123456\nexport BENTO_TELEGRAM_API_HASH="${hash}"\nOTHER=1\n`, {
      mode: 0o600,
    });
    expect(telegramApplication(path, {})).toEqual({ BENTO_TELEGRAM_API_HASH: hash, BENTO_TELEGRAM_API_ID: "123456" });
  });
});

describe("sign-in", () => {
  function port(answers: object[], password = "secret") {
    const calls: string[] = [];
    const shown: string[][] = [];
    const fake: SignInPort = {
      call: async (method, path) => {
        calls.push(`${method} ${path}`);
        return answers.shift();
      },
      password: () => password,
      pause: async () => undefined,
      showQr: (rows) => shown.push(rows),
    };
    return { calls, fake, shown };
  }
  const pending = (row: string) => ({ qr: { rows: [row] }, step: "qr_pending" });

  test("shows each QR once, starts an expired one again and sends the password once", async () => {
    const { calls, fake, shown } = port([
      { step: "signed_out" },
      pending("10"),
      pending("10"),
      pending("01"),
      { step: "failed" },
      pending("11"),
      { step: "password_required" },
      { step: "authorized" },
    ]);
    await followSignIn(fake);
    expect(shown).toEqual([["10"], ["01"], ["11"]]);
    expect(calls.filter((call) => call.endsWith("password"))).toHaveLength(1);
  });

  test("does not try a wrong password twice", async () => {
    const wrong = { error: { code: "telegram_password_invalid" }, step: "password_required" };
    const { calls, fake } = port([{ step: "signed_out" }, { step: "password_required" }, wrong, wrong]);
    await expect(followSignIn(fake)).rejects.toThrow("does not take the password");
    expect(calls.filter((call) => call.endsWith("password"))).toHaveLength(1);
  });

  test("the page draws the modules and has no link", () => {
    const page = qrPage(["10", "01"], "Scan");
    expect(page).toContain('d="M4 4h1v1h-1zM5 5h1v1h-1z"');
    expect(page).not.toMatch(/tg:|token/);
  });
});

test("log lines give names and seconds only", () => {
  const lines: [string, unknown][] = [
    [
      "INFO bento: Telegram asked to wait 31s (EditAdminRequest); retrying in 31.4s",
      { kind: "flood", name: "EditAdminRequest", seconds: 31 },
    ],
    ["WARN bento: Telegram asked to wait 90s after a request", { kind: "flood", name: "other", seconds: 90 }],
    [
      "INFO bento: Vault channel folder step skipped: CHANNEL_PRIVATE",
      { kind: "error", name: "folder:CHANNEL_PRIVATE" },
    ],
    [
      "INFO w: Shared space work on spc_AbCdEf-123456 will be tried again: storage_unavailable",
      { kind: "error", name: "storage_unavailable" },
    ],
    ["INFO bento: Joined a shared space", null],
  ];
  for (const [line, found] of lines) expect(readLogLine(line)).toEqual(found as never);
});

test("an API error keeps its codes and drops the rest", async () => {
  const body = { error: { code: "storage_unavailable", details: { reason: "CHANNEL_PRIVATE" }, message: "Ana" } };
  const error = await apiError(Response.json(body, { status: 503 }));
  expect(error.message).toBe("storage_unavailable (CHANNEL_PRIVATE)");
  const flood = { error: { code: "telegram_flood_wait", details: { retry_after_seconds: 7 } } };
  expect((await apiError(Response.json(flood, { status: 429 }))).retryAfter).toBe(7);
});

test("the state is private and tells accounts apart without naming them", () => {
  const store = Store.create(join(root, "state"), true);
  store.save();
  expect(statSync(join(root, "state")).mode & 0o777).toBe(0o700);
  expect(statSync(join(root, "state", "spaces-real-telegram.json")).mode & 0o777).toBe(0o600);
  expect(store.accountMark(1)).not.toBe(store.accountMark(2));
  expect(Store.load(join(root, "state")).accountMark(1)).toBe(store.accountMark(1));
});

test("the report answers every question and names nobody", () => {
  const store = Store.create(join(root, "report"), false);
  learn("Carlos Ruiz");
  store.measure("S1", "PASS", "Carlos Ruiz | 777000002");
  store.state.observations.push(
    { device: "ana-laptop", kind: "flood", name: "EditAdminRequest", seconds: 5, step: "S1" },
    { device: "ana-laptop", kind: "flood", name: "EditAdminRequest", seconds: 9, step: "S1" },
  );
  const report = renderReport(store.state, "2026-12-24");
  for (const { id } of questions) expect(report).toContain(`| ${id} |`);
  expect(report).toContain("| S1 | ana-laptop | flood | EditAdminRequest | 2 | 9 s |");
  expect(report).toContain("**NOT MEASURED**");
  expect(report).not.toMatch(/Carlos Ruiz|777000002/);
  const first = writeReport(store.state, join(root, "out"));
  expect(writeReport(store.state, join(root, "out"))).not.toBe(first);
});

test("pictures are PNG files, each a different one", () => {
  const [one, two] = [drawPicture(), drawPicture()];
  expect([...one.slice(1, 4)]).toEqual([0x50, 0x4e, 0x47]);
  expect(Bun.hash(one)).not.toBe(Bun.hash(two));
  expect(one.length).toBeLessThan(bigFileBytes / 100);
});
