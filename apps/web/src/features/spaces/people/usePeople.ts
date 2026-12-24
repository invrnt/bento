import type { Space, SpaceInvite, SpaceMember } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import { t } from "../../../i18n/dictionary";
import type { LiveResource } from "./useLiveResource";
import { useLiveResource } from "./useLiveResource";

/** Members and invitations read together. `invites` has the finished ones too: how each ended is in its `outcome`. */
export type People = { invites: SpaceInvite[]; members: SpaceMember[] };

async function loadPeople(spaceId: string, organizer: boolean): Promise<People> {
  // In this order: whoever joins in between shows as a member too.
  const invites = organizer ? (await spacesApi.listInvites(spaceId, { includeFinished: true })).items : [];
  return { invites, members: (await spacesApi.listMembers(spaceId)).items };
}

/** Who is in the space and, for the organizer, who was invited. */
export function usePeople(space: Pick<Space, "id" | "role">, pollMs?: number): LiveResource<People> {
  const organizer = space.role === "owner";
  return useLiveResource(() => loadPeople(space.id, organizer), `${space.id}:${space.role}`, pollMs);
}

/** Someone's name, or words for them while it is not known. */
export function personName(person: { name: string | null; username?: string | null } | null | undefined): string {
  return person?.name?.trim() || (person?.username ? `@${person.username}` : t("people.someone"));
}

/** The organizer's name, or words that fit in the middle of a sentence. */
export function organizerName(space: Pick<Space, "owner">): string {
  return space.owner?.name?.trim() || t("people.organizer");
}
