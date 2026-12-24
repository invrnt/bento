import { BadgeCheck, MoreHorizontal, ShieldCheck, ShieldOff, UserMinus } from "lucide-react";
import type { Space, SpaceMember } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import { Badge } from "../../../components/Badge";
import { Button } from "../../../components/Button";
import type { MenuItem } from "../../../components/Menu";
import { Menu } from "../../../components/Menu";
import { t } from "../../../i18n/dictionary";
import { formatMessage } from "../../../lib/format";
import { PersonAvatar } from "../PersonAvatar";
import { spaceName } from "../spaceModel";
import { personName } from "./usePeople";

export type MemberListProps = {
  /** Nothing can be changed: the space is ending. */
  locked: boolean;
  members: SpaceMember[];
  onRemove: (member: SpaceMember) => void;
  onUnverify: (member: SpaceMember) => void;
  onVerify: (member: SpaceMember) => void;
  /** User ids whose removal is under way. */
  removing: ReadonlySet<number>;
  space: Space;
};

/** The people of a space: who they are, their role, whether they were verified and what can be done. */
export function MemberList({ locked, members, onRemove, onUnverify, onVerify, removing, space }: MemberListProps) {
  return (
    <ul className="divide-y divide-line">
      {members.map((member) => {
        const name = personName(member);
        const leaving = removing.has(member.user_id);
        const items = locked || leaving ? [] : memberActions(member, space, { onRemove, onUnverify, onVerify });
        const role = t(member.role === "owner" ? "spaces.role.owner" : "spaces.role.member");
        return (
          <li className="flex flex-wrap items-center gap-x-3 gap-y-2 px-5 py-3" key={member.user_id}>
            <PersonAvatar name={name} src={spacesApi.avatarUrl(space.id, member.user_id)} />
            <div className="grid min-w-0 flex-1">
              <p className="flex min-w-0 items-center gap-1.5">
                <span className="truncate text-base font-medium text-ink">{name}</span>
                {member.me ? <Badge tone="accent">{t("people.me")}</Badge> : null}
                {member.verified ? (
                  <Badge icon={<BadgeCheck aria-hidden="true" />} tone="success">
                    {t("people.verified")}
                  </Badge>
                ) : null}
              </p>
              <p className="truncate text-sm text-ink-muted">
                {leaving
                  ? t("people.removing")
                  : [role, member.username && `@${member.username}`].filter(Boolean).join(" · ")}
              </p>
            </div>
            {items.length > 0 ? (
              <Menu
                items={items}
                label={formatMessage("people.menu", { name })}
                trigger={<MoreHorizontal aria-hidden="true" />}
                triggerVariant="ghost"
              />
            ) : null}
            {member.key_changed && !leaving && !locked ? (
              <div className="flex w-full flex-wrap items-center justify-between gap-2 rounded-md bg-warning-soft px-3 py-2">
                <p className="text-sm text-warning-ink">{formatMessage("people.keyChanged", { name })}</p>
                {member.safety_emojis ? (
                  <Button onClick={() => onVerify(member)} size="sm">
                    {t("people.menu.verify")}
                  </Button>
                ) : null}
              </div>
            ) : null}
          </li>
        );
      })}
    </ul>
  );
}

function memberActions(
  member: SpaceMember,
  space: Space,
  { onRemove, onUnverify, onVerify }: Pick<MemberListProps, "onRemove" | "onUnverify" | "onVerify">,
): MenuItem[] {
  if (member.me) return [];
  const items: MenuItem[] = [];
  if (member.safety_emojis) {
    items.push({
      icon: <ShieldCheck />,
      id: "verify",
      label: t("people.menu.verify"),
      onSelect: () => onVerify(member),
    });
  }
  if (member.verified) {
    items.push({
      icon: <ShieldOff />,
      id: "unverify",
      label: t("people.menu.unverify"),
      onSelect: () => onUnverify(member),
    });
  }
  if (space.role === "owner" && member.role !== "owner") {
    items.push({
      icon: <UserMinus />,
      id: "remove",
      label: formatMessage("people.menu.remove", { space: spaceName(space) }),
      onSelect: () => onRemove(member),
      separatorBefore: true,
      tone: "danger",
    });
  }
  return items;
}
