import { UsersRound } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import type { Space } from "../../../api/spaces";
import { spaceColors, spacesApi } from "../../../api/spaces";
import { Button } from "../../../components/Button";
import { Callout } from "../../../components/Callout";
import { Dialog } from "../../../components/Dialog";
import { LoadingState } from "../../../components/States";
import { showToast } from "../../../components/Toast";
import { t } from "../../../i18n/dictionary";
import { rescueFocus } from "../../../lib/focus";
import { formatMessage } from "../../../lib/format";
import { errorCode } from "../../onboarding/apiErrors";
import { InviteDialog } from "../people/InviteDialog";
import { spaceErrorText } from "../people/spaceErrors";
import { useMounted } from "../people/useMounted";
import { createLimitText, isMounted, mountedSharedSpaces, spaceName } from "../spaceModel";
import { useSpaces } from "../spacesStore";
import { SpaceFields } from "./SpaceFields";

export type CreateSpaceDialogProps = {
  /** Also after the space was created and the person closed the invitation step. */
  onClose: () => void;
  /** The space exists: the app goes to it. The dialog may stay open to invite people. */
  onCreated: (space: Space) => void;
  open: boolean;
};

/** How long a retry looks for the space of the first attempt, which the engine may still be finishing. */
const checkMs = 1_000;
const maxChecks = 8;

/** Refusals that say for sure that nothing was created; after any other the engine may still finish it. */
const refusals: ReadonlySet<string> = new Set([
  "request_failed",
  "space_limit_reached",
  "spaces_disabled",
  "validation_failed",
  "vault_not_ready",
]);

/** "Crear un espacio compartido…": its name and color, and then straight to inviting someone. */
export function CreateSpaceDialog({ onClose, onCreated, open }: CreateSpaceDialogProps) {
  const [created, setCreated] = useState<Space | null>(null);

  function close() {
    setCreated(null);
    onClose();
  }

  if (!open) return null;
  if (created) return <InviteDialog onClose={close} space={created} />;
  return (
    <CreateSpaceForm
      onClose={close}
      onCreated={(space) => {
        setCreated(space);
        onCreated(space);
      }}
    />
  );
}

function CreateSpaceForm({ onClose, onCreated }: Omit<CreateSpaceDialogProps, "open">) {
  const formId = useId();
  const mounted = useMounted();
  const { data } = useSpaces();
  const shared = mountedSharedSpaces(data);
  const [name, setName] = useState(() => (shared.length === 0 ? t("createSpace.name.suggestion") : ""));
  const [color, setColor] = useState(
    () => spaceColors.find((option) => shared.every((space) => space.color !== option)) ?? spaceColors[0],
  );
  const [busy, setBusy] = useState(false);
  const [checking, setChecking] = useState(false);
  const [nameError, setNameError] = useState<string | undefined>();
  const [problem, setProblem] = useState<string | null>(null);
  // No answer said whether it was created: it can only be asked for again as it was, or there would be two.
  const [uncertain, setUncertain] = useState(false);
  const known = useRef<ReadonlySet<string> | null>(null);
  const finished = useRef(false);
  const wanted = name.trim();

  function arrived(spaces: Space[] | undefined): Space | undefined {
    return spaces?.find(
      (space) =>
        space.kind === "shared" &&
        space.role === "owner" &&
        isMounted(space) &&
        spaceName(space) === wanted &&
        known.current?.has(space.id) === false,
    );
  }

  function finish(space: Space) {
    if (finished.current) return;
    finished.current = true;
    if (mounted.current) onCreated(space);
    else showToast({ message: formatMessage("createSpace.ready", { name: spaceName(space) }), tone: "success" });
  }

  async function create() {
    if (!wanted) {
      setNameError(t("createSpace.name.empty"));
      return;
    }
    setNameError(undefined);
    setProblem(null);
    setBusy(true);
    setChecking(uncertain);
    try {
      if (uncertain) {
        for (let check = 0; check < maxChecks; check += 1) {
          if (check > 0) await new Promise((resolve) => setTimeout(resolve, checkMs));
          // Closed meanwhile: whoever closed it did not ask for another one.
          if (!mounted.current || finished.current) return;
          const found = arrived((await spacesApi.list()).items);
          if (found) return finish(found);
        }
        if (!mounted.current || finished.current) return;
        setChecking(false);
      } else {
        known.current = data ? new Set(data.spaces.map((space) => space.id)) : null;
      }
      finish(await spacesApi.create({ color, name: wanted }));
    } catch (error) {
      const code = errorCode(error);
      if (code === "space_limit_reached") {
        setProblem(createLimitText(data));
      } else if (code === "validation_failed") {
        setNameError(t("spaceError.invalidName"));
      } else {
        const sure = code !== null && refusals.has(code);
        setUncertain((before) => before || !sure);
        setProblem(spaceErrorText(error, wanted));
      }
      setBusy(false);
    }
  }

  const formRef = useRef<HTMLFormElement | null>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `busy` is a deliberate re-run trigger; the effect does not read it
  useEffect(() => {
    // The field that had the focus is replaced while it is created: keep the focus inside the dialog.
    rescueFocus(formRef.current);
  }, [busy]);

  const late = uncertain && (!busy || checking) ? arrived(data?.spaces) : undefined;
  const finishRef = useRef(finish);
  finishRef.current = finish;
  useEffect(() => {
    if (late) finishRef.current(late);
  }, [late]);

  return (
    <Dialog
      actions={
        <>
          <Button onClick={onClose} variant="ghost">
            {t(busy || uncertain ? "common.close" : "setup.cancel")}
          </Button>
          <Button form={formId} loading={busy} type="submit" variant="primary">
            {t(uncertain ? "common.retry" : "createSpace.submit")}
          </Button>
        </>
      }
      icon={<UsersRound />}
      onOpenChange={(open) => !open && onClose()}
      open
      title={t("createSpace.title")}
    >
      <form
        className="grid gap-5 outline-none"
        id={formId}
        onSubmit={(event) => {
          event.preventDefault();
          if (!busy) void create();
        }}
        ref={formRef}
        tabIndex={-1}
      >
        {busy ? (
          <div className="grid gap-1 text-center">
            <LoadingState
              label={formatMessage(checking ? "createSpace.checking" : "createSpace.creating", { name: wanted })}
            />
            <p className="text-sm">{t(checking ? "createSpace.checking.body" : "createSpace.creating.body")}</p>
          </div>
        ) : (
          <>
            <p className="text-ink">{t("createSpace.body")}</p>
            <SpaceFields
              color={color}
              disabled={uncertain}
              error={nameError}
              name={name}
              onColor={setColor}
              onName={setName}
            />
            {problem ? (
              <Callout role="alert" title={problem} tone={uncertain ? "warning" : "danger"}>
                {uncertain ? formatMessage("createSpace.uncertain", { name: wanted }) : null}
              </Callout>
            ) : null}
          </>
        )}
      </form>
    </Dialog>
  );
}
