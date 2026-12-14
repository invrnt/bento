/**
 * Shift+click on a row checkbox, as in file managers and mail clients: every key from `anchor` to `index` (either
 * order, inclusive) takes the new state of the clicked box, so the range is checked when that box was unchecked and
 * cleared when it was checked. Keys outside the range keep their state.
 */
export function checkRange(
  current: ReadonlySet<string>,
  orderedKeys: readonly string[],
  anchor: number,
  index: number,
): Set<string> {
  const next = new Set(current);
  const select = !current.has(orderedKeys[index]);
  const [start, end] = anchor <= index ? [anchor, index] : [index, anchor];
  for (const key of orderedKeys.slice(start, end + 1)) {
    if (select) {
      next.add(key);
    } else {
      next.delete(key);
    }
  }
  return next;
}
