import type { BackupSource } from "../../../api/backup";
import type { ApiClient } from "../../../api/client";

export type BackupDestinationPickerProps = {
  client?: ApiClient;
  /** The source was saved with another destination: read the list again. */
  onChanged: () => void;
  source: BackupSource;
};

/** `Guardar en: Mi espacio ▾` of a backup folder. Placeholder of the frame (Stage 37): it shows nothing yet. */
export function BackupDestinationPicker(_props: BackupDestinationPickerProps) {
  return null;
}
