import { Pencil } from "lucide-react";
import { useId, useState } from "react";
import type { Space } from "../../../api/spaces";
import { spacesApi } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Dialog } from "../../../components/Dialog";
import { t } from "../../../i18n/dictionary";
import { errorCode } from "../../onboarding/apiErrors";
import { SpaceFields } from "../create/SpaceFields";
import { spaceColor, spaceName } from "../spaceModel";
import { spaceErrorText } from "./spaceErrors";
import { useMounted } from "./useMounted";

/** "Cambiar nombre y color", for the organizer. */
export function EditSpaceDialog({
  onClose,
  onDone,
  space,
}: {
  onClose: () => void;
  onDone: () => Promise<void>;
  space: Space;
}) {
  const formId = useId();
  const mounted = useMounted();
  const [name, setName] = useState(space.name ?? "");
  const [color, setColor] = useState(() => spaceColor(space.color));
  const [busy, setBusy] = useState(false);
  const [nameError, setNameError] = useState<string | undefined>();
  const [problem, setProblem] = useState<string | null>(null);

  async function save() {
    const wanted = name.trim();
    if (!wanted) {
      setNameError(t("createSpace.name.empty"));
      return;
    }
    setNameError(undefined);
    setProblem(null);
    setBusy(true);
    try {
      await spacesApi.update(space.id, {
        ...(wanted === space.name ? {} : { name: wanted }),
        ...(color === space.color ? {} : { color }),
      });
      await onDone();
      if (mounted.current) onClose();
    } catch (error) {
      if (errorCode(error) === "validation_failed") setNameError(t("spaceError.invalidName"));
      else setProblem(spaceErrorText(error, spaceName(space)));
      setBusy(false);
    }
  }

  return (
    <Dialog
      actions={
        <>
          <Button onClick={onClose} variant="ghost">
            {t("setup.cancel")}
          </Button>
          <Button form={formId} loading={busy} type="submit" variant="primary">
            {t("people.edit.save")}
          </Button>
        </>
      }
      description={t("people.edit.body")}
      icon={<Pencil />}
      onOpenChange={(open) => !open && onClose()}
      open
      title={t("people.edit")}
    >
      <form
        className="grid gap-4"
        id={formId}
        onSubmit={(event) => {
          event.preventDefault();
          if (!busy) void save();
        }}
      >
        <SpaceFields color={color} error={nameError} name={name} onColor={setColor} onName={setName} />
        {problem ? (
          <Callout role="alert" tone="danger">
            {problem}
          </Callout>
        ) : null}
      </form>
    </Dialog>
  );
}
