import type { ErrorCode, Role } from "./protocol";

// Privacy rule: log only event names, room age, frame counts and error codes.
// Never frame contents, nameplates, mailbox buckets, push addresses, IPs (raw or hashed) or headers.
export type RelayEvent =
  | "room_opened"
  | "peer_joined"
  | "room_burned"
  | "room_expired"
  | "connection_rejected"
  | "frame_rejected"
  | "rate_limited"
  | "mailbox_registered"
  | "mailbox_full"
  | "mailbox_request"
  | "push_failed";

export interface RelayLogFields {
  role?: Role;
  code?: ErrorCode;
  room_age_ms?: number;
  host_frames?: number;
  guest_frames?: number;
  /** Number of push wake-ups sent (or failed) for one mailbox request. */
  pushes?: number;
}

export function logEvent(event: RelayEvent, fields: RelayLogFields = {}): void {
  console.log({ event, ...fields });
}
