import { Upload } from "lucide-react";
import type { ChangeEvent } from "react";
import { useRef } from "react";
import type { ButtonVariant } from "../../components/Button";
import { Button } from "../../components/Button";
import { t } from "../../i18n/dictionary";

export type PhotoUploadButtonProps = {
  /** "Se guardará en Familia", as the button's description. */
  destination?: string | null;
  label?: string;
  /** Receives every chosen file; the upload queue does the transfer and progress. */
  onFiles: (files: File[]) => void;
  variant?: ButtonVariant;
};

export function PhotoUploadButton({
  destination = null,
  label = t("photos.upload"),
  onFiles,
  variant = "primary",
}: PhotoUploadButtonProps) {
  const inputRef = useRef<HTMLInputElement | null>(null);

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
      <Button
        leadingIcon={<Upload />}
        onClick={() => inputRef.current?.click()}
        title={destination ?? undefined}
        variant={variant}
      >
        {label}
      </Button>
    </>
  );
}
