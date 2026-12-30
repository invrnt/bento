import { useCallback, useEffect, useRef, useState } from "react";
import type { SpaceSocial, SpaceSocialApi } from "../../../api/spaceSocial";
import { spaceSocialApi } from "../../../api/spaceSocial";
import type { SpacesApi } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";

export type SocialPeople = Record<number, string>;

export type AssetSocial = {
  /** A change was refused: `limit` is the daily limit, `other` anything else. Cleared by the next success. */
  error: "limit" | "other" | null;
  /** Names of everyone who ever was in the space, by user id. */
  people: SocialPeople;
  social: SpaceSocial | null;
  busy: boolean;
  addComment: (text: string) => Promise<boolean>;
  deleteComment: (commentId: string) => Promise<boolean>;
  editComment: (commentId: string, text: string) => Promise<boolean>;
  toggleLike: () => Promise<boolean>;
};

const peopleBySpace = new Map<string, Promise<SocialPeople>>();

function peopleOf(api: Pick<SpacesApi, "listMembers">, spaceId: string): Promise<SocialPeople> {
  const known = peopleBySpace.get(spaceId);
  if (known) return known;
  const loading = api.listMembers(spaceId, { includeFormer: true }).then(
    ({ items }) => Object.fromEntries(items.map((member) => [member.user_id, member.name])),
    (error: unknown) => {
      peopleBySpace.delete(spaceId);
      throw error;
    },
  );
  peopleBySpace.set(spaceId, loading);
  return loading;
}

/** Forgets the names kept for a space, so the next viewer asks again (tests, and after the people change). */
export function forgetSocialPeople(spaceId?: string) {
  if (spaceId) peopleBySpace.delete(spaceId);
  else peopleBySpace.clear();
}

/**
 * Likes and comments of an item of a shared space, loaded when it is shown and refreshed by each change. Without a
 * `spaceId` (Mi espacio) it asks for nothing.
 */
export function useAssetSocial(
  spaceId: string | null,
  assetId: string,
  api: SpaceSocialApi = spaceSocialApi,
  members: Pick<SpacesApi, "listMembers"> = spacesApi,
): AssetSocial {
  const [social, setSocial] = useState<SpaceSocial | null>(null);
  const [people, setPeople] = useState<SocialPeople>({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<AssetSocial["error"]>(null);
  const current = useRef(`${spaceId}/${assetId}`);
  current.current = `${spaceId}/${assetId}`;

  useEffect(() => {
    let active = true;
    setSocial(null);
    setError(null);
    if (!spaceId) return;
    api.get(spaceId, assetId).then(
      (loaded) => {
        if (active) setSocial(loaded);
      },
      () => undefined,
    );
    return () => {
      active = false;
    };
  }, [api, spaceId, assetId]);

  useEffect(() => {
    let active = true;
    if (!spaceId) return;
    peopleOf(members, spaceId).then(
      (found) => {
        if (active) setPeople(found);
      },
      () => undefined,
    );
    return () => {
      active = false;
    };
  }, [members, spaceId]);

  const run = useCallback(
    async (change: (spaceId: string) => Promise<SpaceSocial>) => {
      if (!spaceId) return false;
      const key = `${spaceId}/${assetId}`;
      setBusy(true);
      try {
        const next = await change(spaceId);
        if (current.current === key) {
          setSocial(next);
          setError(null);
        }
        return true;
      } catch (failure) {
        if (current.current === key) {
          setError((failure as { status?: number }).status === 429 ? "limit" : "other");
        }
        return false;
      } finally {
        setBusy(false);
      }
    },
    [spaceId, assetId],
  );

  return {
    addComment: (text) => run((space) => api.addComment(space, assetId, text)),
    busy,
    deleteComment: (commentId) => run((space) => api.deleteComment(space, commentId)),
    editComment: (commentId, text) => run((space) => api.editComment(space, commentId, text)),
    error,
    people,
    social,
    toggleLike: () => run((space) => api.setLike(space, assetId, !(social?.likes.liked_by_me ?? false))),
  };
}
