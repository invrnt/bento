import type { esDriveUploadSkip } from "../es/driveUploadSkip";

// English copy for what a folder upload leaves out. Keep parity with ../es/driveUploadSkip.ts.
export const enDriveUploadSkip: Record<keyof typeof esDriveUploadSkip, string> = {
  "drive.upload.skipped.one": "{count} developer file left out",
  "drive.upload.skipped.other": "{count} developer files left out",
  "drive.upload.skipped.show": "See what was left out",
  "drive.upload.skipped.more": "and {count} more",
  "drive.upload.skipped.reason.build_output": "build output",
  "drive.upload.skipped.reason.cache": "cache",
  "drive.upload.skipped.reason.dependencies": "dependencies",
  "drive.upload.skipped.reason.gitignore": ".gitignore",
  "drive.upload.skipped.reason.python_environment": "Python environment",
  "drive.upload.skipped.reason.version_control": "version control",
};
