/** What the pass has to answer, and what is said of it until something is measured. */

import type { Result } from "./state";

export interface Question {
  id: string;
  asks: string;
  /** Why this pass has no answer, unless a step gives one. */
  otherwise: string;
}

const notReached = "The step that measures it did not get that far.";

export const journeys: Question[] = [
  { id: "S1", asks: "Create, invite, ask, admit, upload both ways, who added what", otherwise: notReached },
  { id: "S2", asks: "A second device of Carlos fills in by itself", otherwise: notReached },
  { id: "S4", asks: "Remove Carlos: his devices lose the space and the others go on", otherwise: notReached },
  {
    id: "S4 old keys",
    asks: "A batch Carlos posts with his old keys is ignored",
    otherwise:
      "Not possible through the HTTP API, and Telegram does not let a removed account post. `e2e_spaces.rs` covers it on " +
      "the fake cloud.",
  },
  { id: "S10", asks: "The organizer is offline between admitting and granting", otherwise: notReached },
];

export const assumptions: Question[] = [
  { id: "T1 sizes", asks: "A member with only `post_messages` uploads what the owner can", otherwise: notReached },
  { id: "T1 realtime", asks: "A member gets realtime updates of the channel", otherwise: notReached },
  { id: "T2 own", asks: "A member can delete their own posts", otherwise: notReached },
  {
    id: "T2 others",
    asks: "A member cannot edit or delete what others posted",
    otherwise: "Bento refuses before it asks Telegram, so Telegram's own answer is never seen.",
  },
  { id: "T3 history", asks: "A new member reads and downloads what was there before", otherwise: notReached },
  {
    id: "T3 deleted",
    asks: "A deleted message comes back empty to a member",
    otherwise: "The API does not show the answer to one message.",
  },
  { id: "T4 links", asks: "Links with approval and expiry; asking to join before being in", otherwise: notReached },
  { id: "T4 revoked", asks: "A revoked link looks revoked to someone outside", otherwise: notReached },
  {
    id: "T4 again",
    asks: "Asking twice with one link answers `INVITE_REQUEST_SENT` again; an expired link can be revoked",
    otherwise: "Bento does not repeat a request that Telegram took, and links expire after 7 days.",
  },
  { id: "T5 requests", asks: "The organizer lists who asks, with name and whether a contact", otherwise: notReached },
  { id: "T5 promote", asks: "`editAdmin` works right after the approval", otherwise: notReached },
  {
    id: "T5 updates",
    asks: "`UpdatePendingJoinRequests` arrives",
    otherwise: "Bento does not listen to it: it asks for the requests.",
  },
  { id: "T6 access", asks: "A removed account loses the channel and its documents at once", otherwise: notReached },
  {
    id: "T6 references",
    asks: "Old file references stop working for a removed account",
    otherwise: "Bento asks for the message again before each download, so an old reference is never used on its own.",
  },
  { id: "T7 tidy", asks: "Mute, archive and folder work on a channel the account does not own", otherwise: notReached },
  {
    id: "T7 leave",
    asks: "A member can leave",
    otherwise: "Only measured with three accounts, or the step did not get that far.",
  },
  { id: "T7 deleted", asks: "Members get a clean error when the owner deletes the channel", otherwise: notReached },
  { id: "T8", asks: "Flood limits with several accounts in one channel", otherwise: notReached },
  {
    id: "T9",
    asks: "Re-sending a document by reference into another channel",
    otherwise: "Nothing in Bento does it yet (Stage 41).",
  },
  {
    id: "T10",
    asks: "Something tells the organizer which account posted a message",
    otherwise: "Bento does not read the admin log or the author of a post.",
  },
];

export const openQuestions: Question[] = [
  {
    id: "Q revoked for owner",
    asks: "Does `checkChatInvite` of a revoked link look revoked to its owner?",
    otherwise:
      "Bento only asks it when another device of the organizer cancelled an approved invitation; Ana has one device here " +
      "and the API does not show the answer.",
  },
  {
    id: "Q absent admin",
    asks: "Does `editAdmin` on someone absent add them again?",
    otherwise: "Bento checks that the person is there first, exactly to never find out.",
  },
  { id: "Q rejoin", asks: "Can someone removed and unbanned join again?", otherwise: notReached },
  { id: "Q empty rights", asks: "Do empty rights lift a channel ban?", otherwise: notReached },
  { id: "Q pace", asks: "Is the pace of admissions fine for the real flood limits?", otherwise: notReached },
  { id: "Q deleted channel", asks: "What happens on a deleted channel?", otherwise: notReached },
];

export const questions: Question[] = [...journeys, ...assumptions, ...openQuestions];

export function answer(question: Question, measures: Record<string, { result: Result; note: string }>) {
  return measures[question.id] ?? { note: question.otherwise, result: "NOT MEASURED" as const };
}
