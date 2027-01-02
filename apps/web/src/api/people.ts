import { apiClient } from "./client";
import type * as Api from "./generated/schema";

/** People (Personas): the routes of `api/people-contract.md`. The personal space only. */
export type FaceBox = Api.FaceBoxResponse;
/** The contract's closed list; the generated schema only says `string`. */
export type PersonKind = "person" | "cat" | "dog";
export type Person = Omit<Api.PersonResponse, "kind"> & { kind: PersonKind };
export type PeopleStatus = Api.PeopleStatusResponse;
export type PeopleList = Omit<Api.PeopleListResponse, "items"> & { items: Person[] };
export type PhotoFace = Omit<Api.PhotoFaceResponse, "kind"> & { kind: PersonKind };
/** An unnamed group that may be one of one or two named ones: "¿Es Luna?". */
export type Suggestion = Omit<Api.PeopleSuggestionResponse, "candidates" | "kind"> & {
  candidates: Person[];
  kind: PersonKind;
};
/** `same`: who the faces are. `different`: who they are not. */
export type SuggestionAnswer = Required<Api.PeopleSuggestionAnswerRequest>;
/** `people`: the ids the answer named, in `same` or in `different`. */
export type SuggestionUndo = Api.PeopleSuggestionUndoRequest;

export type PeopleApi = {
  answerSuggestion(answer: SuggestionAnswer): Promise<void>;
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
  suggestions(): Promise<Suggestion[]>;
  /** Forgets an answer: the faces leave the people it named, together. */
  undoSuggestion(undo: SuggestionUndo): Promise<void>;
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
    answerSuggestion: (answer) => request<void>("/people/suggestions/answer", { body: answer, method: "POST" }),
    async deleteAll() {
      const answer = await request<Api.PeopleDeletedResponse>("/people", { method: "DELETE" });
      return answer.photos;
    },
    getPerson: (id) => request<Person>(personPath(id)),
    listPeople: (options = {}) => request<PeopleList>(options.hidden ? "/people?hidden=true" : "/people"),
    merge: (id, into) => request<Person>(personPath(id, "/merge"), { body: { into }, method: "POST" }),
    async photoFaces(assetId) {
      const answer = await request<{ items: PhotoFace[] }>(`/photos/${encodeURIComponent(assetId)}/faces`);
      return answer.items;
    },
    removeFaces: (id, faces) => request<Person>(personPath(id, "/faces/remove"), { body: { faces }, method: "POST" }),
    restoreFaces: (id, faces) => request<Person>(personPath(id, "/faces/restore"), { body: { faces }, method: "POST" }),
    setEnabled: (enabled) => request<PeopleStatus>("/people/status", { body: { enabled }, method: "PUT" }),
    status: () => request<PeopleStatus>("/people/status"),
    async suggestions() {
      const answer = await request<{ items: Suggestion[] }>("/people/suggestions");
      return answer.items;
    },
    undoSuggestion: (undo) => request<void>("/people/suggestions/undo", { body: undo, method: "POST" }),
    unmerge: (id) => request<Person>(personPath(id, "/unmerge"), { method: "POST" }),
    update: (id, patch) => request<Person>(personPath(id), { body: patch, method: "PATCH" }),
  };
}

export const peopleApi = createPeopleApi();
