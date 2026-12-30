import { currentSpaceHref, spaceHref, splitSpacePath } from "./spacePath";

/**
 * Client-side navigation for components that are not handed the router's `navigate`
 * callback (toasts, dialogs inside feature pages). `App` re-renders on `popstate`.
 * Library paths stay in the space on screen.
 */
export function navigateTo(href: string): void {
  push(currentSpaceHref(href));
}

/** Goes to a library path of a given space, whatever the one on screen. */
export function navigateToSpace(spaceId: string, href = "/photos"): void {
  push(spaceHref(href, spaceId));
}

/** The page on screen is of another space: the same page at that space's address, without a step in history. */
export function moveToSpace(spaceId: string): void {
  const { pathname, search } = window.location;
  window.history.replaceState({}, "", spaceHref(`${splitSpacePath(pathname).pathname}${search}`, spaceId));
  window.dispatchEvent(new PopStateEvent("popstate"));
}

/** The same page under another address (a renamed id), without a step in history. */
export function replaceWith(href: string): void {
  window.history.replaceState({}, "", currentSpaceHref(href));
  window.dispatchEvent(new PopStateEvent("popstate"));
}

function push(href: string): void {
  if (`${window.location.pathname}${window.location.search}` === href) {
    return;
  }

  window.history.pushState({}, "", href);
  window.dispatchEvent(new PopStateEvent("popstate"));
}
