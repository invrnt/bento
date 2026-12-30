import { PeoplePage } from "../features/people/PeoplePage";
import { navigateTo } from "../lib/navigation";

export function PeopleRoute() {
  return (
    <PeoplePage
      onOpenPerson={(id) => navigateTo(`/people/${encodeURIComponent(id)}`)}
      onOpenSettings={() => navigateTo("/settings/people")}
    />
  );
}
