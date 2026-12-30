import { PersonPage } from "../features/people/PersonPage";
import { splitSpacePath } from "../lib/spacePath";

export function PersonRoute() {
  return <PersonPage personId={personIdFromPath()} />;
}

function personIdFromPath(): string {
  return decodeURIComponent(
    splitSpacePath(window.location.pathname).pathname.replace("/people/", "").replace(/\/$/, ""),
  );
}
