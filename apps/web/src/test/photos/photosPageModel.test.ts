import { describe, expect, it } from "vitest";
import { albumIdOf, timelineEmptyCopy, viewerNeighbors } from "../../features/photos/photosPageModel";

describe("photosPageModel", () => {
  it("reads the album id from an album filter only", () => {
    expect(albumIdOf("album:album_1")).toBe("album_1");
    expect(albumIdOf("all")).toBeNull();
    expect(albumIdOf("favorites")).toBeNull();
  });

  it("finds the lightbox neighbours in the loaded list", () => {
    const assets = [{ id: "a" }, { id: "b" }, { id: "c" }];
    expect(viewerNeighbors(assets, "b")).toEqual({ index: 1, next: { id: "c" }, previous: { id: "a" } });
    expect(viewerNeighbors(assets, "a")).toEqual({ index: 0, next: { id: "b" }, previous: null });
    expect(viewerNeighbors(assets, "c")).toEqual({ index: 2, next: null, previous: { id: "b" } });
  });

  it("has no neighbours for an asset outside the list or nothing open", () => {
    const assets = [{ id: "a" }, { id: "b" }];
    expect(viewerNeighbors(assets, "search_hit")).toEqual({ index: -1, next: null, previous: null });
    expect(viewerNeighbors(assets, null)).toEqual({ index: -1, next: null, previous: null });
  });

  it("picks the empty-timeline copy for each view", () => {
    expect(timelineEmptyCopy("favorites", true)).toEqual({
      body: "favorites.emptyBody",
      title: "favorites.emptyTitle",
    });
    expect(timelineEmptyCopy("album:album_1", false)).toEqual({
      body: "albums.timelineEmptyBody",
      title: "albums.timelineEmptyTitle",
    });
    expect(timelineEmptyCopy("all", false)).toEqual({ body: "photos.emptyBody", title: "photos.emptyTitle" });
    expect(timelineEmptyCopy("videos", false)).toEqual({
      body: "photos.filter.emptyBody",
      title: "photos.filter.emptyTitle",
    });
  });
});
