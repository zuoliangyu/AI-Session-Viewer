import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { followAfterScroll, isNearBottom, readScroll } from "../services/followBottom";

/**
 * Keep the end of a growing conversation in view while the reader is there.
 * Scrolls instantly and at most once per frame: a smooth scroll would never
 * catch up with a fast stream.
 *
 * `active`: live content is shown. `turnId`: a new one means the reader just
 * sent a message, which always brings the end into view. `paused`: something
 * else owns the scroll position. `viewKey` changes when the viewport shows
 * another conversation or is mounted again.
 */
export function useFollowBottom(
  viewportRef: RefObject<HTMLElement | null>,
  { active, turnId, viewKey, paused = false }: { active: boolean; turnId: number; viewKey: string; paused?: boolean },
) {
  const followingRef = useRef(true);
  const pausedRef = useRef(paused);
  pausedRef.current = paused;
  const [detached, setDetached] = useState(false);

  const setFollowing = useCallback((following: boolean) => {
    followingRef.current = following;
    setDetached(!following);
  }, []);
  const scrollToEnd = useCallback(() => {
    const viewport = viewportRef.current;
    if (viewport) viewport.scrollTop = viewport.scrollHeight;
  }, [viewportRef]);
  const jumpToBottom = useCallback(() => {
    setFollowing(true);
    scrollToEnd();
  }, [setFollowing, scrollToEnd]);

  useEffect(() => {
    const viewport = viewportRef.current;
    if (!active || !viewport) return;
    let frame = 0;
    let previous = readScroll(viewport);
    setFollowing(isNearBottom(previous));

    const handleScroll = () => {
      const current = readScroll(viewport);
      const following = followAfterScroll(followingRef.current, previous, current);
      previous = current;
      if (following !== followingRef.current) setFollowing(following);
    };
    const observer = new ResizeObserver(() => {
      if (frame || pausedRef.current || !followingRef.current) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        if (!pausedRef.current && followingRef.current) scrollToEnd();
      });
    });
    viewport.addEventListener("scroll", handleScroll, { passive: true });
    observer.observe(viewport);
    if (viewport.firstElementChild) observer.observe(viewport.firstElementChild);
    return () => {
      viewport.removeEventListener("scroll", handleScroll);
      observer.disconnect();
      cancelAnimationFrame(frame);
      setDetached(false);
    };
  }, [active, viewKey, viewportRef, setFollowing, scrollToEnd]);

  // After the effect above, so a new turn wins over the measured position.
  const jumpedTurnRef = useRef(0);
  useEffect(() => {
    if (!active || !turnId || jumpedTurnRef.current === turnId) return;
    const frame = requestAnimationFrame(() => {
      jumpedTurnRef.current = turnId;
      if (!pausedRef.current) jumpToBottom();
    });
    return () => cancelAnimationFrame(frame);
  }, [active, turnId, jumpToBottom]);

  // When history takes over a finished reply its height changes once more.
  const shownRef = useRef({ active, viewKey });
  useLayoutEffect(() => {
    const previous = shownRef.current;
    shownRef.current = { active, viewKey };
    if (!previous.active || active || previous.viewKey !== viewKey || pausedRef.current || !followingRef.current) return;
    scrollToEnd();
    const frame = requestAnimationFrame(scrollToEnd);
    return () => cancelAnimationFrame(frame);
  }, [active, viewKey, scrollToEnd]);

  return { detached: active && detached, jumpToBottom };
}
