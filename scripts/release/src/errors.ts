/** The errors the command line reports as `bento-release: <message>` with exit code 2. */

export class ReleaseError extends Error {
  override name = "ReleaseError";
}

/** A version is malformed or the manifests disagree. */
export class VersionError extends Error {
  override name = "VersionError";
}

export class ChangelogError extends Error {
  override name = "ChangelogError";
}

export class SigningError extends Error {
  override name = "SigningError";
}

/** A build step failed; `log` is its log file. */
export class StepError extends Error {
  override name = "StepError";
  constructor(
    readonly step: string,
    message: string,
    readonly log?: string,
  ) {
    super(message);
  }
}
