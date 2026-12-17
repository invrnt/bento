// AppImages only exist on Linux: posix paths even when the tests run on Windows.
import { posix as path } from "node:path";

export interface AppImageFileInfo {
  isFile(): boolean;
  uid: number;
  mode: number;
}

// biome-ignore lint/suspicious/noControlCharactersInRegex: rejects control characters on purpose
const CONTROL_CHARACTERS = /[\u0000-\u001f\u007f]/u;

/**
 * The `APPIMAGE` path when this executable runs from that AppImage, otherwise `null`. `APPIMAGE` is inherited
 * environment (another AppImage may have started Bento), so it counts only while the AppImage runtime has mounted
 * this very executable (`APPDIR`).
 */
export function mountedAppImage(environment: NodeJS.ProcessEnv, execPath: string): string | null {
  const appImage = environment.APPIMAGE;
  if (!appImage || !isDescendant(environment.APPDIR, execPath)) return null;
  return appImage;
}

/**
 * An absolute, normalized path without control characters that names a regular file (not a link) owned by the
 * current user and not writable by everyone. Bento writes this path into autostart entries and replaces the file
 * on update, so anything else is refused.
 */
export async function trustedAppImage(
  candidate: string,
  lstat: (file: string) => Promise<AppImageFileInfo>,
  uid: number | undefined = process.getuid?.(),
): Promise<boolean> {
  if (!path.isAbsolute(candidate) || path.normalize(candidate) !== candidate || CONTROL_CHARACTERS.test(candidate))
    return false;
  try {
    const info = await lstat(candidate);
    return info.isFile() && (uid === undefined || info.uid === uid) && (info.mode & 0o002) === 0;
  } catch {
    return false;
  }
}

function isDescendant(root: string | undefined, candidate: string): boolean {
  if (!root || !path.isAbsolute(root)) return false;
  const child = path.relative(root, candidate);
  return child !== "" && !child.startsWith("..") && !path.isAbsolute(child);
}
