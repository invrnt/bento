import type { Space } from "../../../api/spaces";
import { PageHeader } from "../../../components/PageHeader";
import { t } from "../../../i18n/dictionary";
import { peopleCount, spaceName } from "../spaceModel";

export type SpacePeoplePageProps = { space: Space };

/** `/spaces/<id>/people`: who is in the space and its settings. Placeholder of the frame (Stage 37). */
export function SpacePeoplePage({ space }: SpacePeoplePageProps) {
  return (
    <PageHeader
      description={`${spaceName(space)} · ${peopleCount(space.members_count)}`}
      title={t("route.spacePeople.title")}
    />
  );
}
