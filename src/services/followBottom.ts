const NEAR_BOTTOM_PX = 48;

export interface ScrollMetrics {
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
}

export function readScroll({ scrollTop, scrollHeight, clientHeight }: ScrollMetrics): ScrollMetrics {
  return { scrollTop, scrollHeight, clientHeight };
}

export function isNearBottom({ scrollTop, scrollHeight, clientHeight }: ScrollMetrics): boolean {
  return scrollHeight - clientHeight - scrollTop <= NEAR_BOTTOM_PX;
}

/**
 * Whether to keep following the end after a scroll event. Moving up stops it at
 * once, however small the movement; coming back near the end resumes it.
 * Growing content does not count as leaving, and neither does the browser
 * moving up because the content became shorter.
 */
export function followAfterScroll(following: boolean, previous: ScrollMetrics, current: ScrollMetrics): boolean {
  if (current.scrollHeight - current.clientHeight - current.scrollTop <= 2) return true;
  if (current.scrollTop < previous.scrollTop && current.scrollHeight >= previous.scrollHeight) return false;
  return following || isNearBottom(current);
}
