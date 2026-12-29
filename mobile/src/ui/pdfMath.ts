// Sizes of the PDF viewer's pages, pure for the tests.

export const MIN_ZOOM = 1;
export const MAX_ZOOM = 5;
export const clampZoom = (z: number) => Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, z));

/** Most pixels one page's canvas gets: iOS draws nothing above 16.7 million, and several are alive at once. */
export const MAX_PIXELS = 8_000_000;
/** Canvas pixels per CSS pixel for a page shown `width` × `height`. */
export const pixelRatio = (width: number, height: number, dpr: number) => Math.min(dpr, Math.sqrt(MAX_PIXELS / (width * height)));

/** The page (from 1) at `y` down the document; `ratios` are the pages' height / width. */
export function pageAt(ratios: number[], width: number, gap: number, y: number): number {
  let end = gap;
  for (let i = 0; i < ratios.length; i++) {
    end += ratios[i] * width + gap;
    if (y < end) return i + 1;
  }
  return Math.max(1, ratios.length);
}

/** Where `y` goes when the pages' width changes from `was` to `now` (a turned phone): the same spot of the same page, as gaps keep their size. */
export function turned(ratios: number[], was: number, now: number, gap: number, y: number): number {
  const gaps = Math.min(y, pageAt(ratios, was, gap, y) * gap);
  return gaps + ((y - gaps) * now) / was;
}
