import { Upload } from "lucide-react";
import type { ChangeEvent } from "react";
import { useId, useRef } from "react";
import type { ButtonVariant } from "../../components/Button";
import { Button } from "../../components/Button";
import { t } from "../../i18n/dictionary";
import { DestinationNote } from "../spaces/DestinationNote";

export type PhotoUploadButtonProps = {
  /** "Se guardará en Familia", beside the button and as its description. */
  destination?: string | null;
  /** The note is already in sight beside another button: here it is only read out. */
  destinationShown?: boolean;
  label?: string;
  /** Receives every chosen file; the upload queue does the transfer and progress. */
  onFiles: (files: File[]) => void;
  variant?: ButtonVariant;
};

export function PhotoUploadButton({
  destination = null,
  destinationShown = false,
  label = t("photos.upload"),
  onFiles,
  variant = "primary",
}: PhotoUploadButtonProps) {
  const inputRef = useRef<HTMLInputElement | null>(null);
  const destinationId = useId();

  function onChange(event: ChangeEvent<HTMLInputElement>) {
    const input = event.currentTarget;
    const files = Array.from(input.files ?? []);
    input.value = "";
    if (files.length > 0) {
      onFiles(files);
    }
  }

  return (
    <>
      <input
        accept="image/*,video/*"
        aria-label={t("photos.upload")}
        className="sr-only"
        multiple
        onChange={onChange}
        ref={inputRef}
        tabIndex={-1}
        type="file"
      />
      <DestinationNote className={destinationShown ? "sr-only" : undefined} id={destinationId} text={destination} />
      <Button
        aria-describedby={destination ? destinationId : undefined}
        leadingIcon={<Upload />}
        onClick={() => inputRef.current?.click()}
        variant={variant}
      >
        {label}
      </Button>
    </>
  );
}
