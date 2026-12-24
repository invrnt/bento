import type { RefObject } from "react";
import { useEffect, useRef } from "react";

/** False once the component is gone: an answer that arrives later must not close what is on screen by then. */
export function useMounted(): RefObject<boolean> {
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  return mounted;
}
