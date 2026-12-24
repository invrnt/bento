/** Signs each device in to its test account with a QR, and refuses any account that has a Bento already. */

import { existsSync, rmSync } from "node:fs";
import { join } from "node:path";
import { sleep } from "../lib/engine";
import { ApiError, type Fleet, type Json, people } from "./fleet";
import { Refused, readPassword } from "./options";
import { say, sayPath } from "./sanitize";
import { type DeviceId, type PersonId, privateDir, privateFile, type Store } from "./state";

const phones: Record<PersonId, string> = { ana: "ANA (organizes)", beto: "BETO", carlos: "CARLOS" };

export function qrPage(rows: string[], title: string): string {
  const side = rows.length + 8;
  const modules = rows.flatMap((row, y) =>
    [...row].flatMap((module, x) => (module === "1" ? [`M${x + 4} ${y + 4}h1v1h-1z`] : [])),
  );
  return `<!doctype html><meta charset="utf-8"><meta http-equiv="refresh" content="3"><title>${title}</title>
<body style="font:20px sans-serif;text-align:center;background:#fff;color:#000"><h1>${title}</h1>
<p>Telegram › Settings › Devices › Link Desktop Device</p>
<svg viewBox="0 0 ${side} ${side}" width="420" shape-rendering="crispEdges"><rect width="100%" height="100%" fill="#fff"/>
<path d="${modules.join("")}"/></svg><p>This page renews itself.</p></body>
`;
}

export interface SignInPort {
  call(method: string, path: string, body?: Json): Promise<Json>;
  showQr(rows: string[]): void;
  password(): string;
  pause(milliseconds: number): Promise<void>;
}

/** Follows one sign-in until the account is in. */
export async function followSignIn(port: SignInPort, timeoutMs = 600_000): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  let shown = "";
  let restarts = 0;
  let passwordSent = false;
  let status = await port.call("GET", "/account");
  if (status.step !== "authorized") status = await port.call("POST", "/account/login/qr");
  for (;;) {
    if (status.step === "authorized") return;
    if (Date.now() > deadline) throw new Refused("Nobody scanned the QR in time: run signin again");
    if (status.step === "qr_pending" && status.qr) {
      const code = status.qr.rows.join("\n");
      if (code !== shown) port.showQr(status.qr.rows);
      shown = code;
    } else if (status.step === "password_required") {
      // Once: Telegram punishes wrong passwords.
      if (passwordSent) throw new Refused("Telegram does not take the password of that file");
      passwordSent = true;
      status = await port.call("POST", "/account/login/password", { password: port.password() });
      if (status.step === "password_required" && status.error) {
        throw new Refused("Telegram does not take the password of that file");
      }
      continue;
    } else if (status.step === "failed" || status.step === "signed_out") {
      restarts += 1;
      if (restarts > 5) throw new Refused("Telegram did not accept the sign-in: try again in a while");
      await port.pause(2_000);
      status = await port.call("POST", "/account/login/qr");
      continue;
    }
    await port.pause(1_000);
    status = await port.call("GET", "/account");
  }
}

export async function signIn(
  fleet: Fleet,
  store: Store,
  ids: DeviceId[],
  passwordFiles: Partial<Record<PersonId, string>>,
): Promise<void> {
  for (const id of ids) {
    if (store.state.devices[id] === "in") {
      say(`${id}: signed in before`);
      continue;
    }
    fleet.step = "signin";
    await fleet.start(id);
    try {
      await signInDevice(fleet, store, id, passwordFiles[people[id]]);
    } finally {
      await fleet.stop(id);
    }
  }
}

async function signInDevice(fleet: Fleet, store: Store, id: DeviceId, passwordFile?: string): Promise<void> {
  const person = people[id];
  const page = join(store.root, "qr", `${id}.html`);
  privateDir(join(store.root, "qr"));
  try {
    await followSignIn({
      call: (method, path, body) => fleet.call(id, method, path, body),
      password: () => {
        if (passwordFile) return readPassword(passwordFile);
        throw new Refused(
          `The account of ${person} has two-step verification: run signin again with --password-file ${person}=<file>`,
        );
      },
      pause: sleep,
      showQr: (rows) => {
        const first = !existsSync(page);
        privateFile(page, qrPage(rows, `Scan with the phone of ${phones[person]}`));
        if (first) sayPath(`${id}: open this page and scan it with the phone of ${phones[person]}:`, page);
      },
    });
  } catch (error) {
    if (error instanceof ApiError && error.code === "telegram_not_available") {
      throw new Refused("This engine did not take the Telegram application: see docs/dev/telegram-credentials.md");
    }
    throw error;
  } finally {
    rmSync(page, { force: true });
  }
  try {
    await accept(fleet, store, id);
  } catch (error) {
    // Nothing of an account that is not for this test stays here.
    await fleet.call(id, "POST", "/account/logout").catch(() => undefined);
    throw error;
  }
  store.state.devices[id] = "in";
  store.save();
  say(`${id}: signed in`);
}

/** The right account, and without a Bento of its own. */
async function accept(fleet: Fleet, store: Store, id: DeviceId): Promise<void> {
  const { people: known } = store.state;
  const person = people[id];
  const mark = store.accountMark(await fleet.account(id));
  for (const [other, { account }] of Object.entries(known)) {
    if (other !== person && account === mark) throw new Refused(`That is the account of ${other}: use another one`);
  }
  const before = known[person]?.account;
  if (before && before !== mark) throw new Refused(`That is not the account ${person} used on the other device`);
  await checkNoVault(fleet, store, id);
  known[person] = { account: mark, vault: known[person]?.vault ?? "none" };
  store.save();
}

/** Until this test makes a vault in an account, there must be none. */
export async function checkNoVault(fleet: Fleet, store: Store, id: DeviceId): Promise<void> {
  const person = people[id];
  if ((store.state.people[person]?.vault ?? "none") !== "none") return;
  const { state } = await fleet.call(id, "GET", "/vault");
  if (state !== "no_vault") {
    throw new Refused(
      `The account of ${person} already has a Bento library (or it could not be told). This test only takes accounts ` +
        "that never had one. Nothing of it was touched, and this device was signed out.",
    );
  }
}
