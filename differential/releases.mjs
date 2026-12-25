// The historical standalone runner still tests every profile by default.
export const releases = ["8.4.10", "9.7.4", "26.7.0", "26.10.0"];

export function selectedReleases(requested = process.env.MYLITEDB_REFERENCE_RELEASE) {
  if (requested === undefined) return releases;
  if (!releases.includes(requested)) {
    throw new Error(`Unsupported reference release ${requested}. Expected one of ${releases.join(", ")}`);
  }
  return [requested];
}
