import { Card } from "../../../components/Card";
import { useCurrentSpace } from "../../spaces/SpaceContext";
import { SpaceTile } from "../../spaces/SpaceTile";
import { spaceDetail, spaceName } from "../../spaces/spaceModel";

export type SpacesSectionProps = { onNavigate: (href: string) => void };

/** Ajustes › Espacios; listed only while shared spaces are on. Placeholder of the frame (Stage 37): a plain list. */
export function SpacesSection(_props: SpacesSectionProps) {
  const { sharedSpaces } = useCurrentSpace();
  if (sharedSpaces.length === 0) return null;
  return (
    <Card padding="none">
      <ul className="divide-y divide-line">
        {sharedSpaces.map((space) => (
          <li className="flex items-center gap-3 px-5 py-3" key={space.id}>
            <SpaceTile color={space.color ?? ""} name={spaceName(space)} />
            <span className="grid min-w-0">
              <span className="truncate text-base font-medium text-ink">{spaceName(space)}</span>
              <span className="truncate text-sm text-ink-muted">{spaceDetail(space)}</span>
            </span>
          </li>
        ))}
      </ul>
    </Card>
  );
}
