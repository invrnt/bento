import type { ApiClient } from "./client";
import { apiClient } from "./client";
import type * as Api from "./generated/schema";

/** Likes and comments of one item of a shared space; every change answers the whole of it again. */
export type SpaceSocial = Api.SpaceSocialResponse;
export type SpaceComment = Api.SpaceCommentResponse;

export type SpaceSocialApi = {
  addComment(spaceId: string, assetId: string, text: string): Promise<SpaceSocial>;
  deleteComment(spaceId: string, commentId: string): Promise<SpaceSocial>;
  editComment(spaceId: string, commentId: string, text: string): Promise<SpaceSocial>;
  get(spaceId: string, assetId: string): Promise<SpaceSocial>;
  setLike(spaceId: string, assetId: string, liked: boolean): Promise<SpaceSocial>;
};

/** Longest comment the engine takes. */
export const maxCommentLength = 2000;

export function createSpaceSocialApi(client: ApiClient = apiClient): SpaceSocialApi {
  const item = (spaceId: string, assetId: string) =>
    `/spaces/${encodeURIComponent(spaceId)}/assets/${encodeURIComponent(assetId)}`;
  const comment = (spaceId: string, commentId: string) =>
    `/spaces/${encodeURIComponent(spaceId)}/comments/${encodeURIComponent(commentId)}`;
  return {
    addComment: (spaceId, assetId, text) =>
      client.request(`${item(spaceId, assetId)}/comments`, { body: { text }, method: "POST" }),
    deleteComment: (spaceId, commentId) => client.request(comment(spaceId, commentId), { method: "DELETE" }),
    editComment: (spaceId, commentId, text) =>
      client.request(comment(spaceId, commentId), { body: { text }, method: "PATCH" }),
    get: (spaceId, assetId) => client.request(`${item(spaceId, assetId)}/social`),
    setLike: (spaceId, assetId, liked) =>
      client.request(`${item(spaceId, assetId)}/like`, { body: { liked }, method: "PUT" }),
  };
}

export const spaceSocialApi = createSpaceSocialApi();
