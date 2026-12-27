import type { Pairing } from "../../api/pairing";

export const pairing = (overrides: Partial<Pairing> = {}): Pairing => ({
  code: "ABCD-EFGH",
  error: null,
  expires_at: "2026-12-08T10:05:00Z",
  host_approved: false,
  via_phone: false,
  id: "pr_1",
  link: null,
  number: null,
  number_choices: null,
  peer: null,
  qr: null,
  role: "guest",
  sas: null,
  state: "waiting",
  telegram_qr: null,
  transport: "relay",
  vault: null,
  web_link: null,
  ...overrides,
});
