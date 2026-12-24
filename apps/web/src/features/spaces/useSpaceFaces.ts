import { useEffect, useRef, useState } from "react";
import type { Space } from "../../api/spaces";
import { spacesApi } from "../../api/spaces";

export type SpaceFace = { id: number; name: string; src: string };

const maxFaces = 3;

async function facesOf(spaceId: string): Promise<SpaceFace[]> {
  const { items } = await spacesApi.listMembers(spaceId);
  return items.slice(0, maxFaces).map((member) => ({
    id: member.user_id,
    name: member.name,
    src: spacesApi.avatarUrl(spaceId, member.user_id),
  }));
}

/** The first people of each space, asked for once while `spaces` is not empty. Without them the row has no faces. */
export function useSpaceFaces(
  spaces: Space[],
  load: (spaceId: string) => Promise<SpaceFace[]> = facesOf,
): Record<string, SpaceFace[]> {
  const [faces, setFaces] = useState<Record<string, SpaceFace[]>>({});
  const loadRef = useRef(load);
  loadRef.current = load;
  const key = spaces.map((space) => `${space.id}:${space.members_count}`).join(",");

  useEffect(() => {
    if (!key) return;
    let active = true;
    for (const entry of key.split(",")) {
      const spaceId = entry.slice(0, entry.lastIndexOf(":"));
      loadRef.current(spaceId).then(
        (found) => {
          if (active) setFaces((current) => ({ ...current, [spaceId]: found.slice(0, maxFaces) }));
        },
        () => undefined,
      );
    }
    return () => {
      active = false;
    };
  }, [key]);

  return faces;
}
