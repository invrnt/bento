import { currentSpaceHref, spaceHref } from "./spacePath";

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

function push(href: string): void {
  if (`${window.location.pathname}${window.location.search}` === href) {
    return;
  }

  window.history.pushState({}, "", href);
  window.dispatchEvent(new PopStateEvent("popstate"));
}
