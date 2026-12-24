import type { ApiClient, RequestOptions } from "./client";
import { absoluteApiPath, apiClient } from "./client";
import type { Narrow } from "./derive";
import type * as Api from "./generated/schema";

/** The space every person has; routes that take no space mean this one. */
export const personalSpaceId = "personal";

export type SpaceKind = "personal" | "shared";
export type SpaceRole = "owner" | "member";
export type SpaceState = "active" | "bootstrapping" | "left" | "removed" | "closed";
export type SpaceColor = "indigo" | "shu" | "green" | "amber";

/** In the order the engine hands out defaults. */
export const spaceColors: readonly SpaceColor[] = ["indigo", "shu", "green", "amber"];

/** `SpaceResponse` with its enums narrowed. The personal space has no `name`, `color` nor `owner`. */
export type Space = Narrow<
  Api.SpaceResponse,
  { color: SpaceColor | null; kind: SpaceKind; role: SpaceRole; state: SpaceState }
>;
/** `enabled`: shared spaces are on; an older engine does not say. */
export type SpaceList = Omit<Narrow<Api.SpacesResponse, { items: Space[] }>, "enabled"> & { enabled?: boolean };

export type SpaceMember = Narrow<Api.SpaceMemberResponse, { role: SpaceRole }>;
export type SpaceMemberRemoval = Narrow<Api.SpaceMemberRemovalResponse, { member: SpaceMember }>;

export type SpaceInviteState = "open" | "approved" | "completed" | "revoked" | "expired";
export type SpaceInviteRequest = Narrow<
  Api.SpaceInviteRequestResponse,
  { state: "pending" | "approved" | "dismissed" }
>;
export type SpaceInviteOutcome = Narrow<
  Api.SpaceInviteOutcomeResponse,
  { result: "granted" | "cancelled" | "expired" | "keys_changed" | "keys_in_use" | "member_gone" | "ended" }
>;
export type SpaceInvite = Narrow<
  Api.SpaceInviteResponse,
  { outcome: SpaceInviteOutcome | null; requests: SpaceInviteRequest[]; state: SpaceInviteState }
>;

export type SpaceJoinState =
  | "waiting_approval"
  | "joining"
  | "bootstrapping"
  | "completed"
  | "rejected"
  | "expired"
  | "cancelled"
  | "failed";
export type SpaceJoin = Narrow<Api.SpaceJoinResponse, { state: SpaceJoinState }>;
export type SpaceJoinPreview = Narrow<
  Api.SpaceJoinPreviewResponse,
  { reason: "limit" | "expired" | "vault_not_ready" | "own_space" | "former_member" | null }
>;

export type SpaceEventItem = Narrow<
  Api.SpaceEventItemResponse,
  { kind: "image" | "video" | "document" | "pdf" | "audio" | "other" }
>;
export type SpaceEvent = Narrow<Api.SpaceEventResponse, { kind: "added" | "trashed"; samples: SpaceEventItem[] }>;
export type SpaceEventsAck = Api.SpaceEventsAckRequest;

export type SpaceTransfer = Narrow<
  Api.SpaceTransferResponse,
  { mode: "copy" | "move"; state: "running" | "completed" | "failed" | "cancelled" }
>;
export type SpaceTransferRequest = Api.SpaceTransferRequest;

/** Who added or trashed something in a shared space; `name` is null until it arrives. */
export type SpacePerson = Api.SpacePerson;

export type SpacesApi = {
  ackEvents(spaceId: string, ack: SpaceEventsAck): Promise<{ items: SpaceEvent[] }>;
  approveRequest(spaceId: string, inviteId: string, request: Api.SpaceApproveRequest): Promise<SpaceInvite>;
  /** The Telegram photo of a member, or of someone asking to join; 404 when there is none. */
  avatarUrl(spaceId: string, userId: number): string;
  cancelJoin(joinId: string): Promise<SpaceJoin>;
  cancelTransfer(transferId: string): Promise<SpaceTransfer>;
  /** Asking again with the same `creationId` answers with the same space, never with a second one. */
  create(request: { color: SpaceColor; creationId: string; name: string }): Promise<Space>;
  createInvite(spaceId: string): Promise<SpaceInvite>;
  delete(spaceId: string, confirmName: string): Promise<Api.SpaceDeletedResponse>;
  /** Takes an ended space off the list. */
  dismiss(spaceId: string): Promise<Api.SpaceDismissedResponse>;
  get(spaceId: string): Promise<Space>;
  getJoin(joinId: string): Promise<SpaceJoin>;
  getTransfer(transferId: string): Promise<SpaceTransfer>;
  /** Asks to join with an invitation link. */
  join(link: string): Promise<SpaceJoin>;
  leave(spaceId: string, options?: Api.SpaceLeaveRequest): Promise<Api.SpaceLeftResponse>;
  list(): Promise<SpaceList>;
  listEvents(spaceId: string, options?: { limit?: number }): Promise<{ items: SpaceEvent[] }>;
  /** Open and approved ones; with `includeFinished`, also those that ended in the last 30 days, with their `outcome`. */
  listInvites(spaceId: string, options?: { includeFinished?: boolean }): Promise<{ items: SpaceInvite[] }>;
  listJoins(): Promise<{ items: SpaceJoin[] }>;
  listMembers(spaceId: string, options?: { includeFormer?: boolean }): Promise<{ items: SpaceMember[] }>;
  listTransfers(): Promise<{ items: SpaceTransfer[] }>;
  /** Reads the link only; nothing is sent. */
  previewJoin(link: string): Promise<SpaceJoinPreview>;
  rejectRequest(spaceId: string, inviteId: string, userId: number): Promise<SpaceInvite>;
  removeMember(spaceId: string, userId: number): Promise<SpaceMemberRemoval>;
  /** "Reparar acceso": rotates the keys for the current members. */
  repair(spaceId: string): Promise<Space>;
  revokeInvite(spaceId: string, inviteId: string): Promise<SpaceInvite>;
  startTransfer(request: SpaceTransferRequest): Promise<Api.SpaceTransferStartResponse>;
  undoTransfer(transferId: string): Promise<SpaceTransfer>;
  update(
    spaceId: string,
    changes: Narrow<Api.SpaceUpdateRequest, { color?: SpaceColor; name?: string; notify?: boolean }>,
  ): Promise<Space>;
  /** Records (or clears) that the emojis on the screen are the same on both sides. */
  verifyMember(spaceId: string, userId: number, request: Api.SpaceVerifyRequest): Promise<SpaceMember>;
};

export function createSpacesApi(client: ApiClient = apiClient): SpacesApi {
  const request = <TResponse>(path: string, options?: RequestOptions) => client.request<TResponse>(path, options);
  const space = (id: string) => `/spaces/${encodeURIComponent(id)}`;
  const member = (id: string, userId: number) => `${space(id)}/members/${userId}`;
  const invite = (id: string, inviteId: string) => `${space(id)}/invites/${encodeURIComponent(inviteId)}`;
  const joinPath = (id: string) => `/spaces/joins/${encodeURIComponent(id)}`;
  const transfer = (id: string) => `/spaces/transfers/${encodeURIComponent(id)}`;

  return {
    ackEvents: (spaceId, ack) => request(`${space(spaceId)}/events/ack`, { body: ack, method: "POST" }),
    approveRequest: (spaceId, inviteId, body) =>
      request(`${invite(spaceId, inviteId)}/approve`, { body, method: "POST" }),
    avatarUrl: (spaceId, userId) => absoluteApiPath(`${member(spaceId, userId)}/avatar`, client),
    cancelJoin: (joinId) => request(joinPath(joinId), { method: "DELETE" }),
    cancelTransfer: (transferId) => request(transfer(transferId), { method: "DELETE" }),
    create: ({ color, creationId, name }) =>
      request("/spaces", { body: { color, creation_id: creationId, name }, method: "POST" }),
    createInvite: (spaceId) => request(`${space(spaceId)}/invites`, { method: "POST" }),
    delete: (spaceId, confirmName) =>
      request(space(spaceId), { body: { confirm_name: confirmName }, method: "DELETE" }),
    dismiss: (spaceId) => request(`${space(spaceId)}/dismiss`, { method: "POST" }),
    get: (spaceId) => request(space(spaceId)),
    getJoin: (joinId) => request(joinPath(joinId)),
    getTransfer: (transferId) => request(transfer(transferId)),
    join: (link) => request("/spaces/joins", { body: { link }, method: "POST" }),
    leave: (spaceId, options = {}) => request(`${space(spaceId)}/leave`, { body: { ...options }, method: "POST" }),
    list: () => request("/spaces"),
    listEvents: (spaceId, options = {}) => request(`${space(spaceId)}/events`, { query: { limit: options.limit } }),
    listInvites: (spaceId, options = {}) =>
      request(`${space(spaceId)}/invites`, { query: { include_finished: options.includeFinished } }),
    listJoins: () => request("/spaces/joins"),
    listMembers: (spaceId, options = {}) =>
      request(`${space(spaceId)}/members`, { query: { include_former: options.includeFormer } }),
    listTransfers: () => request("/spaces/transfers"),
    previewJoin: (link) => request("/spaces/joins/preview", { body: { link }, method: "POST" }),
    rejectRequest: (spaceId, inviteId, userId) =>
      request(`${invite(spaceId, inviteId)}/reject`, { body: { user_id: userId }, method: "POST" }),
    removeMember: (spaceId, userId) => request(member(spaceId, userId), { method: "DELETE" }),
    repair: (spaceId) => request(`${space(spaceId)}/repair`, { method: "POST" }),
    revokeInvite: (spaceId, inviteId) => request(invite(spaceId, inviteId), { method: "DELETE" }),
    startTransfer: (body) => request("/spaces/transfer", { body, method: "POST" }),
    undoTransfer: (transferId) => request(`${transfer(transferId)}/undo`, { method: "POST" }),
    update: (spaceId, changes) => request(space(spaceId), { body: { ...changes }, method: "PATCH" }),
    verifyMember: (spaceId, userId, body) => request(`${member(spaceId, userId)}/verify`, { body, method: "POST" }),
  };
}

export const spacesApi = createSpacesApi();
