import { useEffect } from "react";
import { personalSpaceId } from "../../api/spaces";
import { moveToSpace } from "../../lib/navigation";
import { useCurrentSpace } from "./SpaceContext";

/** `moving`: it is of another space of this device and the address is about to say so. `gone`: of one that is not here. */
export type EntityStanding = "gone" | "here" | "moving";

/**
 * A photo or an album is asked for by its id alone, so an address of one space can bring something of another. It is
 * never shown under the wrong name: the page moves to the right address, or says that it is not here.
 */
export function useEntitySpace(entitySpaceId: string | null | undefined): EntityStanding {
  const { enabled, id, sharedSpaces } = useCurrentSpace();
  const elsewhere = enabled && entitySpaceId && entitySpaceId !== id ? entitySpaceId : null;
  const known = elsewhere === personalSpaceId || sharedSpaces.some((space) => space.id === elsewhere);
  const target = known ? elsewhere : null;

  useEffect(() => {
    if (target) moveToSpace(target);
  }, [target]);

  if (!elsewhere) return "here";
  return known ? "moving" : "gone";
}
