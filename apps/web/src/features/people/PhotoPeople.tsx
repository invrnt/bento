import { PawPrint, UsersRound } from "lucide-react";
import type { ReactNode } from "react";
import { useEffect, useState } from "react";

import type { PeopleApi, PhotoFace } from "../../api/people";
import { peopleApi } from "../../api/people";
import { t } from "../../i18n/dictionary";
import { formatPlural } from "../../lib/format";
import { currentSpaceHref } from "../../lib/spacePath";
import { isPet } from "./kind";

export type PhotoPeopleProps = {
  api?: Pick<PeopleApi, "photoFaces">;
  assetId: string;
  onOpenPerson?: (id: string) => void;
};

/** "Personas: Ana, Luis, +1 sin nombre" in the viewer's info panel, and the pets on a line of their own; nothing without them. */
export function PhotoPeople({ api = peopleApi, assetId, onOpenPerson }: PhotoPeopleProps) {
  const [faces, setFaces] = useState<PhotoFace[]>([]);

  useEffect(() => {
    let active = true;
    setFaces([]);
    api
      .photoFaces(assetId)
      .then((found) => {
        if (active) setFaces(found);
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [api, assetId]);

  const pets = faces.filter((face) => isPet(face.kind));
  const people = faces.filter((face) => !isPet(face.kind));
  return (
    <>
      <FacesLine faces={people} icon={<UsersRound />} label={t("people.inPhoto")} onOpenPerson={onOpenPerson} />
      <FacesLine faces={pets} icon={<PawPrint />} label={t("people.petsInPhoto")} onOpenPerson={onOpenPerson} />
    </>
  );
}

function FacesLine({
  faces,
  icon,
  label,
  onOpenPerson,
}: {
  faces: PhotoFace[];
  icon: ReactNode;
  label: string;
  onOpenPerson?: (id: string) => void;
}) {
  const named = new Map<string, string>();
  const unnamed = new Set<string>();
  for (const face of faces) {
    if (!face.person_id || face.small) continue;
    if (face.name) named.set(face.person_id, face.name);
    else unnamed.add(face.person_id);
  }
  if (named.size === 0 && unnamed.size === 0) return null;

  return (
    <div className="flex gap-3">
      <span aria-hidden="true" className="mt-0.5 text-white/50 [&_svg]:size-4">
        {icon}
      </span>
      <div className="min-w-0 flex-1">
        <dt className="sr-only">{label}</dt>
        <dd className="flex flex-wrap gap-x-2 gap-y-1">
          {[...named].map(([id, name]) => (
            <a
              className="focus-ring rounded-xs underline-offset-2 hover:underline"
              href={currentSpaceHref(`/people/${encodeURIComponent(id)}`)}
              key={id}
              onClick={(event) => {
                if (!onOpenPerson) return;
                event.preventDefault();
                onOpenPerson(id);
              }}
            >
              {name}
            </a>
          ))}
          {unnamed.size > 0 ? (
            <span className="text-white/60">
              {formatPlural(unnamed.size, { one: "people.inPhotoUnnamed.one", other: "people.inPhotoUnnamed.other" })}
            </span>
          ) : null}
        </dd>
      </div>
    </div>
  );
}
