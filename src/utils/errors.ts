/** Message text of a thrown value. */
export function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** Whether a lazily imported script or stylesheet could not be loaded
 *  (offline, or replaced by a newer build). Wording differs per engine. */
export function isChunkLoadError(error: unknown): boolean {
  return /dynamically imported module|importing a module script failed|unable to preload css|loading (css )?chunk .* failed/i
    .test(errorText(error));
}
