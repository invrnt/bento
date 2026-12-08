import type { FormEvent, ReactNode } from "react";
import { useState } from "react";
import { Button } from "../../../components/Button";
import { Input } from "../../../components/Input";
import { t } from "../../../i18n/dictionary";
import { canPickDirectory, pickDirectory } from "../../onboarding/desktopHost";

/** Picks a folder with the desktop dialog, or asks for a typed path in the browser. */
export function FolderPickerButton({
  icon,
  label,
  onPick,
  pickTitle,
  variant,
}: {
  icon: ReactNode;
  label: string;
  onPick: (path: string) => void;
  pickTitle: string;
  variant?: "ghost";
}) {
  const [typing, setTyping] = useState(false);
  const [path, setPath] = useState("");

  async function start() {
    if (canPickDirectory()) {
      const picked = await pickDirectory(pickTitle);
      if (picked) onPick(picked);
      return;
    }
    setTyping(true);
  }

  function submit(event: FormEvent) {
    event.preventDefault();
    if (!path.trim()) return;
    onPick(path.trim());
    setPath("");
    setTyping(false);
  }

  if (typing) {
    return (
      <form className="flex flex-wrap items-end gap-2" onSubmit={submit}>
        <Input
          autoFocus
          className="font-mono text-sm"
          hideLabel
          label={t("backup.typePath.label")}
          onChange={(event) => setPath(event.target.value)}
          onKeyDown={(event) => event.key === "Escape" && setTyping(false)}
          placeholder={t("backup.typePath.placeholder")}
          value={path}
          wrapperClassName="w-64"
        />
        <Button disabled={!path.trim()} type="submit" variant="primary">
          {t("backup.typePath.add")}
        </Button>
      </form>
    );
  }

  return (
    <Button leadingIcon={icon} onClick={() => void start()} variant={variant}>
      {label}
    </Button>
  );
}
