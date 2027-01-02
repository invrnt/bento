import type { LucideIcon } from "lucide-react";
import { Cat, Dog, UserRound } from "lucide-react";

import type { PersonKind } from "../../api/people";

export function isPet(kind: PersonKind): boolean {
  return kind === "cat" || kind === "dog";
}

/** People go with people and pets with pets: the two never mix. */
export function sameSide(left: { kind: PersonKind }, right: { kind: PersonKind }): boolean {
  return isPet(left.kind) === isPet(right.kind);
}

export function kindIcon(kind: PersonKind): LucideIcon {
  if (kind === "cat") return Cat;
  return kind === "dog" ? Dog : UserRound;
}
