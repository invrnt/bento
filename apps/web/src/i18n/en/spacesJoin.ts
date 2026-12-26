// English copy of the invitation page (`/invite`) and the note of the first run;
// merged into `en` in ../dictionary.ts. Keep parity with ../es/spacesJoin.ts.
import type { esSpacesJoin } from "../es/spacesJoin";
export const enSpacesJoin: Record<keyof typeof esSpacesJoin, string> = {
  "joinSpace.ask": "Ask to join",
  "joinSpace.askAgain": "Ask to join again",
  "joinSpace.back": "Back to Bento",
  "joinSpace.blocked.already": "You’re already in this space.",
  "joinSpace.blocked.expired": "This invitation expired. Ask {owner} for a new one.",
  "joinSpace.blocked.former":
    "Your Telegram account was in this space before and can’t join it again. Ask {owner} to create a new space or to invite another account of yours.",
  "joinSpace.blocked.limit":
    "You already have {count} shared spaces, the maximum. To join this one, leave another one first.",
  "joinSpace.blocked.limit.requests":
    "Your spaces and your requests already add up to {count}, the maximum. To join this one, first cancel a request in Settings › Spaces.",
  "joinSpace.blocked.own": "This invitation is yours. Send it to the person you want to invite.",
  "joinSpace.blocked.used": "This invitation was already used or cancelled. Ask {owner} for a new one.",
  "joinSpace.body": "A Bento shared space. You’ll see what’s there and can add photos and files.",
  "joinSpace.cancel.body":
    "You’ll stop asking to join {space}. While the invitation is open you can ask again with the same link.",
  "joinSpace.cancel.keep": "Keep waiting",
  "joinSpace.cancel.late":
    "You were already let in: {space} is about to appear. If you don’t want it, you can leave from People.",
  "joinSpace.cancel.title": "Cancel your request?",
  "joinSpace.cancelled": "You cancelled your request.",
  "joinSpace.downloading.body": "You can go in now: what’s there will keep appearing.",
  "joinSpace.ended.expired":
    "The invitation expired. Ask {owner} for a new one. If that doesn’t work either, they can invite another Telegram account of yours.",
  "joinSpace.ended.generic": "Something went wrong while joining. Ask {owner} for a new invitation.",
  "joinSpace.ended.gone": "This request no longer exists. Open the invitation link again.",
  "joinSpace.ended.lost": "Access to {space} was lost before the download finished. Talk to {owner}.",
  "joinSpace.ended.rejected":
    "{owner} didn’t let you in or closed this invitation. If you think it’s a mistake, ask for another one. If that doesn’t work either, they can invite another Telegram account of yours.",
  "joinSpace.ended.rejected.noOwner":
    "You weren’t let in or the invitation was closed. If you think it’s a mistake, ask for another one. If that doesn’t work either, another Telegram account of yours can be invited.",
  "joinSpace.ended.stale": "The space changed after this invitation was created. Ask {owner} for a new one.",
  "joinSpace.ended.title": "You couldn’t join {space}",
  "joinSpace.ended.unsafe":
    "Bento could not check that the invitation comes from {owner}, so it did not join. Ask for a new one.",
  "joinSpace.expires": "Valid until {date}",
  "joinSpace.invalid": "The link is incomplete or isn’t an invitation. Ask them to send it again.",
  "joinSpace.inviter": "whoever invited you",
  "joinSpace.joining.body":
    "We’re setting up your access. It can take a while if {owner} doesn’t have Bento open. You can close this screen.",
  "joinSpace.joining.title": "You’ve been let into {space}",
  "joinSpace.later": "Not now",
  "joinSpace.loading": "Reading the invitation…",
  "joinSpace.none": "There is no open invitation here. For safety, Bento doesn’t keep the link: open it again.",
  "joinSpace.open": "Open {space}",
  "joinSpace.paste.label": "Or paste the link here",
  "joinSpace.paste.submit": "See invitation",
  "joinSpace.preparing": "Your Bento is still getting ready. You’ll be able to ask in a moment.",
  "joinSpace.private":
    "Your personal space is still only yours. Shared spaces are in beta: also keep what you don’t want to lose somewhere else.",
  "joinSpace.readmission.body":
    "Your account was already in {space}. Compare these emojis with {owner}, in person or on a call: if you both see the same ones in the same order, they will give you access again.",
  "joinSpace.readmission.later": "You can close this screen. To see the emojis again, open the same link.",
  "joinSpace.readmission.title": "Waiting for {owner} to give you access again",
  "joinSpace.ready.title": "You’re in {space}",
  "joinSpace.setUp": "Connect my Telegram",
  "joinSpace.setUp.body":
    "To join you need to connect your Telegram. When you finish you’ll come back to this invitation.",
  "joinSpace.state.downloading": "Downloading…",
  "joinSpace.state.joining": "You’ve been let in. Setting up your access…",
  "joinSpace.state.readmission": "Waiting for {owner} to compare the emojis and give you access again",
  "joinSpace.state.waiting": "Waiting to be let in",
  "joinSpace.title": "{owner} invites you to {space}",
  "joinSpace.title.expired": "The invitation to {space} expired",
  "joinSpace.title.former": "You can’t join {space} again",
  "joinSpace.title.noOwner": "You were invited to {space}",
  "joinSpace.title.own": "Your invitation to {space}",
  "joinSpace.title.used": "The invitation to {space} no longer works",
  "joinSpace.unlock": "Unlock my cloud",
  "joinSpace.unlock.body":
    "To join, first unlock your cloud on this device. When you finish you’ll come back to this invitation.",
  "joinSpace.waiting.body": "We let {owner} know. You can close this screen: we’ll tell you when they let you in.",
  "joinSpace.waiting.cancel": "Cancel request",
  "joinSpace.waiting.emojis":
    "Once you’re in, you and {owner} can compare these emojis in People\u00a0› Verify, to check that nobody got in between:",
  "joinSpace.waiting.title": "Waiting to be let into {space}",
  "joinSpace.waiting.until": "If nobody answers before {date}, the request expires.",
};
