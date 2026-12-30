import { apiClient } from "./client";
import type * as Api from "./generated/schema";

/** People (Personas): the routes of `api/people-contract.md`. The personal space only. */
export type FaceBox = Api.FaceBoxResponse;
export type Person = Api.PersonResponse;
export type PeopleStatus = Api.PeopleStatusResponse;
export type PeopleList = Api.PeopleListResponse;
export type PhotoFace = Api.PhotoFaceResponse;

export type PeopleApi = {
  deleteAll(): Promise<number>;
  getPerson(id: string): Promise<Person>;
  listPeople(options?: { hidden?: boolean }): Promise<PeopleList>;
  merge(id: string, into: string): Promise<Person>;
  photoFaces(assetId: string): Promise<PhotoFace[]>;
  /** "Not this person": `faces` are `asset_id:idx` keys. */
  removeFaces(id: string, faces: string[]): Promise<Person>;
  restoreFaces(id: string, faces: string[]): Promise<Person>;
  setEnabled(enabled: boolean): Promise<PeopleStatus>;
  status(): Promise<PeopleStatus>;
  unmerge(id: string): Promise<Person>;
  /** Names (a group becomes a person: use the answer's id), renames, hides or shows. */
  update(id: string, patch: { hidden?: boolean; name?: string }): Promise<Person>;
};

type ApiRequest = <TResponse>(
  path: string,
  options?: { body?: BodyInit | Record<string, unknown>; method?: string },
) => Promise<TResponse>;

/** The face key the People routes take. */
export function faceKey(assetId: string, idx: number): string {
  return `${assetId}:${idx}`;
}

function personPath(id: string, rest = ""): string {
  return `/people/${encodeURIComponent(id)}${rest}`;
}

export function createPeopleApi(request: ApiRequest = apiClient.request): PeopleApi {
  return {
    async deleteAll() {
      const answer = await request<Api.PeopleDeletedResponse>("/people", { method: "DELETE" });
      return answer.photos;
    },
    getPerson: (id) => request<Person>(personPath(id)),
    listPeople: (options = {}) => request<PeopleList>(options.hidden ? "/people?hidden=true" : "/people"),
    merge: (id, into) => request<Person>(personPath(id, "/merge"), { body: { into }, method: "POST" }),
    async photoFaces(assetId) {
      const answer = await request<Api.PhotoFacesResponse>(`/photos/${encodeURIComponent(assetId)}/faces`);
      return answer.items;
    },
    removeFaces: (id, faces) => request<Person>(personPath(id, "/faces/remove"), { body: { faces }, method: "POST" }),
    restoreFaces: (id, faces) => request<Person>(personPath(id, "/faces/restore"), { body: { faces }, method: "POST" }),
    setEnabled: (enabled) => request<PeopleStatus>("/people/status", { body: { enabled }, method: "PUT" }),
    status: () => request<PeopleStatus>("/people/status"),
    unmerge: (id) => request<Person>(personPath(id, "/unmerge"), { method: "POST" }),
    update: (id, patch) => request<Person>(personPath(id), { body: patch, method: "PATCH" }),
  };
}

export const peopleApi = createPeopleApi();
