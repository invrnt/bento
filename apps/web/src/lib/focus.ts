import { useEffect, useRef } from "react";

/**
 * After a control took itself away: moves the focus to `preferred`, or to the page's content, when it was left on
 * `<body>`. Whoever is already somewhere else stays there.
 */
export function rescueFocus(preferred?: HTMLElement | null): void {
  const active = document.activeElement;
  if (active && active !== document.body) return;
  (preferred ?? document.getElementById("main-content"))?.focus({ preventScroll: true });
}

/**
 * For a dialog that cannot be closed while its request is out. The pressed button is disabled then and would drop the
 * focus: it waits on the status text, and goes back to the button when the request fails.
 */
export function useBusyFocus(busy: boolean) {
  const buttonRef = useRef<HTMLButtonElement | null>(null);
  const statusRef = useRef<HTMLParagraphElement | null>(null);
  const wasBusy = useRef(false);
  useEffect(() => {
    if (busy) statusRef.current?.focus();
    else if (wasBusy.current) buttonRef.current?.focus();
    wasBusy.current = busy;
  }, [busy]);
  return { buttonRef, statusRef };
}
