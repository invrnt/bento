// Spanish copy for what a folder upload leaves out (developer folders, `.gitignore`); merged into `es` in
// ../dictionary.ts. Keep parity with ../en/driveUploadSkip.ts. Contract: docs/api/endpoint-map.md (upload-plan).
export const esDriveUploadSkip = {
  "drive.upload.skipped.one": "{count} archivo omitido por ser de desarrollo",
  "drive.upload.skipped.other": "{count} archivos omitidos por ser de desarrollo",
  "drive.upload.skipped.show": "Ver qué se omitió",
  "drive.upload.skipped.more": "y {count} más",
  "drive.upload.skipped.reason.build_output": "compilación",
  "drive.upload.skipped.reason.cache": "caché",
  "drive.upload.skipped.reason.dependencies": "dependencias",
  "drive.upload.skipped.reason.gitignore": ".gitignore",
  "drive.upload.skipped.reason.python_environment": "entorno de Python",
  "drive.upload.skipped.reason.version_control": "control de versiones",
} as const;
