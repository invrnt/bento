import { describe, expect, it } from "vitest";
import type { SlideshowState } from "../../features/photos/slideshow/slideshowModel";
import {
  currentSlideId,
  initialSlideshowState,
  shuffleOrder,
  slideshowReducer,
  upcomingSlideId,
} from "../../features/photos/slideshow/slideshowModel";

function run(state: SlideshowState, ...actions: Parameters<typeof slideshowReducer>[1][]): SlideshowState {
  return actions.reduce(slideshowReducer, state);
}

/** A fixed "random" sequence, so shuffles are repeatable. */
function sequence(...values: number[]): () => number {
  let at = 0;
  return () => values[at++ % values.length];
}

describe("slideshow model", () => {
  it("starts playing at the given photo, every 5 s, in natural order", () => {
    const state = initialSlideshowState(["a", "b", "c"], "b");
    expect(currentSlideId(state)).toBe("b");
    expect(upcomingSlideId(state)).toBe("c");
    expect(state.playing).toBe(true);
    expect(state.intervalMs).toBe(5000);
  });

  it("starts at the first photo when the start is unknown and drops duplicate ids", () => {
    const state = initialSlideshowState(["a", "b", "a"], "zzz");
    expect(state.ids).toEqual(["a", "b"]);
    expect(currentSlideId(state)).toBe("a");
  });

  it("moves forward and back, wrapping around both ends", () => {
    const start = initialSlideshowState(["a", "b", "c"]);
    expect(currentSlideId(run(start, { type: "next" }, { type: "next" }, { type: "next" }))).toBe("a");
    expect(currentSlideId(run(start, { type: "previous" }))).toBe("c");
  });

  it("bumps the step on every move so the timer restarts, even onto the same photo", () => {
    const single = initialSlideshowState(["a"]);
    const moved = run(single, { type: "next" });
    expect(currentSlideId(moved)).toBe("a");
    expect(moved.step).toBe(single.step + 1);
    expect(upcomingSlideId(single)).toBeNull();
  });

  it("toggles play and changes the interval", () => {
    const state = run(
      initialSlideshowState(["a"]),
      { type: "toggle-play" },
      { intervalMs: 10000, type: "set-interval" },
    );
    expect(state.playing).toBe(false);
    expect(state.intervalMs).toBe(10000);
  });

  it("skips a photo that failed, in the direction of travel", () => {
    const forward = run(initialSlideshowState(["a", "b", "c"]), { type: "next" }, { id: "b", type: "failed" });
    expect(currentSlideId(forward)).toBe("c");
    const backward = run(initialSlideshowState(["a", "b", "c"]), { type: "previous" }, { id: "c", type: "failed" });
    expect(currentSlideId(backward)).toBe("b");
    // Failed photos are left out of later moves.
    expect(currentSlideId(run(forward, { type: "previous" }))).toBe("a");
    expect(upcomingSlideId(run(forward, { type: "previous" }))).toBe("c");
  });

  it("marks a preloaded photo as failed without moving", () => {
    const state = run(initialSlideshowState(["a", "b", "c"]), { id: "b", type: "failed" });
    expect(currentSlideId(state)).toBe("a");
    expect(upcomingSlideId(state)).toBe("c");
    expect(run(state, { id: "zzz", type: "failed" })).toBe(state);
  });

  it("has nothing to show once every photo failed or the list is empty", () => {
    const state = run(initialSlideshowState(["a", "b"]), { id: "a", type: "failed" }, { id: "b", type: "failed" });
    expect(currentSlideId(state)).toBeNull();
    expect(upcomingSlideId(state)).toBeNull();
    expect(run(state, { type: "next" })).toBe(state);
    expect(currentSlideId(initialSlideshowState([]))).toBeNull();
  });

  it("shuffles the other photos after the current one and restores natural order when turned off", () => {
    const ids = ["a", "b", "c", "d", "e"];
    const start = run(initialSlideshowState(ids), { type: "next" });
    const shuffled = run(start, { random: sequence(0, 0.5, 0.99, 0.2), type: "toggle-shuffle" });
    expect(shuffled.shuffle).toBe(true);
    expect(currentSlideId(shuffled)).toBe("b");
    expect(shuffled.order[0]).toBe("b");
    expect([...shuffled.order].sort()).toEqual(ids);
    expect(shuffled.order).not.toEqual(ids);

    const moved = run(shuffled, { type: "next" });
    const plain = run(moved, { random: Math.random, type: "toggle-shuffle" });
    expect(plain.shuffle).toBe(false);
    expect(plain.order).toEqual(ids);
    expect(currentSlideId(plain)).toBe(currentSlideId(moved));
  });

  it("shuffleOrder keeps every id once and puts the first id first", () => {
    const order = shuffleOrder(["a", "b", "c", "d"], "c", sequence(0.1, 0.9, 0.4));
    expect(order[0]).toBe("c");
    expect([...order].sort()).toEqual(["a", "b", "c", "d"]);
    expect(shuffleOrder(["a", "b"], null, () => 0)).toHaveLength(2);
  });
});
