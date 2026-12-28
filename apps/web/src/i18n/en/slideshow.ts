import type { esSlideshow } from "../es/slideshow";

// English copy for the photo slideshow; keep parity with ../es/slideshow.ts.
export const enSlideshow: Record<keyof typeof esSlideshow, string> = {
  "slideshow.start": "Slideshow",
  "slideshow.startFromHere": "Slideshow from this photo",
  "slideshow.playMemory": "Play as a slideshow",
  "slideshow.label": "Photo slideshow",
  "slideshow.loading": "Getting the slideshow ready…",
  "slideshow.empty": "There are no photos to show.",
  "slideshow.loadError": "Couldn't get the slideshow ready.",
  "slideshow.play": "Play",
  "slideshow.pause": "Pause",
  "slideshow.previous": "Previous photo",
  "slideshow.next": "Next photo",
  "slideshow.shuffle": "Shuffle",
  "slideshow.interval": "Time per photo",
  "slideshow.seconds": "{seconds} s",
  "slideshow.secondsLong": "{seconds} seconds per photo",
  "slideshow.exit": "Exit slideshow",
  "slideshow.position": "{current} of {total}",
  "slideshow.hint.play": "pause",
};
