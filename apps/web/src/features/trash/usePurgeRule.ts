import { useEffect, useMemo, useState } from "react";
import type { SpacesApi } from "../../api/spaces";
import { spacesApi } from "../../api/spaces";
import type { TrashItem } from "../../api/trash";
import { useCurrentSpace } from "../spaces/SpaceContext";

export type PurgeRule = {
  /** Offer "Borrar para siempre" on this item; the engine decides either way. */
  canPurge: (item: TrashItem) => boolean;
  /** Not everything here is this person's to delete: a member of a shared space, not its organizer. */
  limited: boolean;
  /** The organizer's name, when it is known. */
  owner: string | null;
};

/** This person in the space; no `id` when it could not be found out. */
type OwnId = { id: number | null; spaceId: string };

/**
 * Who may delete forever: anyone in Mi espacio; in a shared space its organizer, and each person what they added. An
 * item whose author is not known is offered, as is everything when this person could not be told apart: the engine
 * keeps what it must and says so.
 */
export function usePurgeRule(listMembers: SpacesApi["listMembers"] = spacesApi.listMembers): PurgeRule {
  const { shared } = useCurrentSpace();
  const memberOf = shared && shared.role !== "owner" ? shared.id : null;
  const owner = shared?.owner?.name?.trim() || null;
  const [own, setOwn] = useState<OwnId | null>(null);

  useEffect(() => {
    if (!memberOf) return;
    let active = true;
    listMembers(memberOf).then(
      ({ items }) => {
        if (active) setOwn({ id: items.find((member) => member.me)?.user_id ?? null, spaceId: memberOf });
      },
      () => {
        if (active) setOwn({ id: null, spaceId: memberOf });
      },
    );
    return () => {
      active = false;
    };
  }, [listMembers, memberOf]);

  return useMemo(() => {
    const known = own?.spaceId === memberOf ? own : null;
    return {
      canPurge: (item) => {
        if (!memberOf || !item.added_by) return true;
        return known !== null && (known.id === null || known.id === item.added_by.user_id);
      },
      limited: memberOf !== null,
      owner,
    };
  }, [memberOf, own, owner]);
}
