import { DriveBrowser } from "../features/drive/DriveBrowser";
import { openDriveFolder, revealKeyFromHistory } from "../features/drive/driveLocation";
import { splitSpacePath } from "../lib/spacePath";

export type DriveRouteProps = {
  pathname?: string;
};

export function DriveRoute({ pathname = window.location.pathname }: DriveRouteProps) {
  const initialFolderId = folderIdFromPath(pathname);

  return (
    <DriveBrowser initialFolderId={initialFolderId} onNavigate={openDriveFolder} revealKey={revealKeyFromHistory()} />
  );
}

export function folderIdFromPath(pathname: string): string | null {
  const match = /^\/drive\/folders\/([^/]+)\/?$/.exec(splitSpacePath(pathname).pathname);
  return match ? decodeURIComponent(match[1]) : null;
}
