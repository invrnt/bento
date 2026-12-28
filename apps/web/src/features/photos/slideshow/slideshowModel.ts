/** Seconds per photo the slideshow offers, in milliseconds; the middle one is the default. */
export const slideshowIntervals = [3000, 5000, 10000] as const;
export type SlideshowInterval = (typeof slideshowIntervals)[number];
export const defaultSlideshowInterval: SlideshowInterval = 5000;

export type SlideshowState = {
  /** Photos in their natural order (album, favorites or memory order). */
  ids: readonly string[];
  /** Play order: `ids`, or a shuffle of them that starts at the photo shown when shuffle was turned on. */
  order: readonly string[];
  position: number;
  /** Which way the last move went, so a photo that fails to load is skipped in the same direction. */
  direction: 1 | -1;
  failed: ReadonlySet<string>;
  intervalMs: SlideshowInterval;
  playing: boolean;
  shuffle: boolean;
  /** Bumped on every move, so the auto-advance timer restarts even when the order wraps onto the same photo. */
  step: number;
};

export type SlideshowAction =
  | { type: "next" }
  | { type: "previous" }
  | { type: "toggle-play" }
  | { type: "set-interval"; intervalMs: SlideshowInterval }
  | { random: () => number; type: "toggle-shuffle" }
  | { id: string; type: "failed" };

export function initialSlideshowState(ids: readonly string[], startId?: string | null): SlideshowState {
  const unique = Array.from(new Set(ids));
  const start = startId ? unique.indexOf(startId) : -1;
  return {
    direction: 1,
    failed: new Set(),
    ids: unique,
    intervalMs: defaultSlideshowInterval,
    order: unique,
    playing: true,
    position: Math.max(0, start),
    shuffle: false,
    step: 0,
  };
}

/** The photo to show now, or `null` when there is none left (empty list, or every photo failed to load). */
export function currentSlideId(state: SlideshowState): string | null {
  if (state.order.length === 0 || state.failed.size >= state.order.length) {
    return null;
  }
  return state.order[state.position] ?? null;
}

/** The position `direction` leads to from `from`, wrapping around and skipping failed photos; `null` if none. */
function seek(state: SlideshowState, from: number, direction: 1 | -1): number | null {
  const total = state.order.length;
  for (let offset = 1; offset <= total; offset += 1) {
    const position = (((from + direction * offset) % total) + total) % total;
    if (!state.failed.has(state.order[position])) {
      return position;
    }
  }
  return null;
}

/** The photo after the current one in play order (what to preload), or `null` when there is no other photo. */
export function upcomingSlideId(state: SlideshowState): string | null {
  if (currentSlideId(state) === null) {
    return null;
  }
  const position = seek(state, state.position, 1);
  return position === null || position === state.position ? null : state.order[position];
}

/** Fisher–Yates over the photos other than `firstId`, which plays first. `random` returns [0, 1). */
export function shuffleOrder(ids: readonly string[], firstId: string | null, random: () => number): string[] {
  const rest = ids.filter((id) => id !== firstId);
  for (let index = rest.length - 1; index > 0; index -= 1) {
    const swap = Math.floor(random() * (index + 1));
    [rest[index], rest[swap]] = [rest[swap], rest[index]];
  }
  return firstId !== null && ids.includes(firstId) ? [firstId, ...rest] : rest;
}

function move(state: SlideshowState, direction: 1 | -1): SlideshowState {
  if (currentSlideId(state) === null) {
    return state;
  }
  const position = seek(state, state.position, direction);
  return position === null ? state : { ...state, direction, position, step: state.step + 1 };
}

export function slideshowReducer(state: SlideshowState, action: SlideshowAction): SlideshowState {
  switch (action.type) {
    case "next":
      return move(state, 1);
    case "previous":
      return move(state, -1);
    case "toggle-play":
      return { ...state, playing: !state.playing, step: state.step + 1 };
    case "set-interval":
      return action.intervalMs === state.intervalMs ? state : { ...state, intervalMs: action.intervalMs };
    case "toggle-shuffle": {
      const current = currentSlideId(state);
      const shuffle = !state.shuffle;
      const order = shuffle ? shuffleOrder(state.ids, current, action.random) : state.ids;
      const position = current === null ? 0 : Math.max(0, order.indexOf(current));
      return { ...state, order, position, shuffle };
    }
    case "failed": {
      if (state.failed.has(action.id) || !state.ids.includes(action.id)) {
        return state;
      }
      const failed = new Set(state.failed).add(action.id);
      const next = { ...state, failed };
      if (state.order[state.position] !== action.id) {
        return next;
      }
      const position = seek(next, state.position, state.direction);
      return position === null ? next : { ...next, position, step: state.step + 1 };
    }
  }
}
