import type { ReactNode } from "react";
import { createContext, useContext, useMemo } from "react";
import type { Space } from "../../api/spaces";
import { personalSpaceId } from "../../api/spaces";
import { t } from "../../i18n/dictionary";
import { formatMessage } from "../../lib/format";
import type { SpaceApis } from "./spaceApis";
import { spaceApis } from "./spaceApis";
import type { SpacesData } from "./spaceModel";
import { mountedSharedSpaces, spaceName } from "./spaceModel";

export type CurrentSpace = {
  /** Shared spaces are on in this device. */
  enabled: boolean;
  id: string;
  /** "Mi espacio" or the space's name. */
  name: string;
  /** The shared space on screen; null in Mi espacio. */
  shared: Space | null;
  /** The shared spaces that work on this device, the current one included. */
  sharedSpaces: Space[];
};

const personal: CurrentSpace = {
  enabled: false,
  id: personalSpaceId,
  name: t("spaces.personal"),
  shared: null,
  sharedSpaces: [],
};

/** Without a provider (tests, first run) everything is Mi espacio with the feature off. */
const SpaceContext = createContext<CurrentSpace>(personal);

export function SpaceProvider({
  children,
  data,
  spaceId,
}: {
  children: ReactNode;
  data: SpacesData | null;
  spaceId: string;
}) {
  const value = useMemo((): CurrentSpace => {
    const sharedSpaces = mountedSharedSpaces(data);
    const shared = sharedSpaces.find((space) => space.id === spaceId) ?? null;
    return {
      enabled: data?.enabled ?? false,
      id: shared ? shared.id : personalSpaceId,
      name: shared ? spaceName(shared) : t("spaces.personal"),
      shared,
      sharedSpaces,
    };
  }, [data, spaceId]);
  return <SpaceContext.Provider value={value}>{children}</SpaceContext.Provider>;
}

export function useCurrentSpace(): CurrentSpace {
  return useContext(SpaceContext);
}

/** The API clients of the space on screen. */
export function useSpaceApis(): SpaceApis {
  const { enabled, id } = useCurrentSpace();
  return spaceApis(id, enabled);
}

/** "Se guardará en Familia" for every upload surface; null for someone who has no shared spaces. */
export function useDestinationText(): string | null {
  const { name, sharedSpaces } = useCurrentSpace();
  return sharedSpaces.length > 0 ? formatMessage("spaces.destination", { name }) : null;
}
