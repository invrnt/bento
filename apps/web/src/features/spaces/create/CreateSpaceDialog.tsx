import type { Space } from "../../../api/spaces";

export type CreateSpaceDialogProps = {
  /** Also after the space was created and the person closed the invitation step. */
  onClose: () => void;
  /** The space exists: the app goes to it. The dialog may stay open to invite people. */
  onCreated: (space: Space) => void;
  open: boolean;
};

/** "Crear un espacio compartido…". Placeholder of the frame (Stage 37): it shows nothing yet. */
export function CreateSpaceDialog(_props: CreateSpaceDialogProps) {
  return null;
}
