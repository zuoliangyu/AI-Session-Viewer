/** Bulk loading reads far more per request than scrolling does. */
export const BULK_PAGE_SIZE = 300;
const MAX_CATCH_UP_PAGES = 10;

interface MessageLoadingState {
  source: string;
  selectedFilePath: string | null;
  messagesGeneration: number;
  messagesHasMore: boolean;
  messagesHasNewer: boolean;
  messagesLoading: boolean;
  loadedStart: number;
  loadedEnd: number;
  messagesTotal: number;
  loadMoreMessages: (pageSize?: number) => Promise<void>;
  loadNewerMessages: (pageSize?: number) => Promise<void>;
}

function sameWindow(initial: MessageLoadingState, signal: AbortSignal) {
  return (state: MessageLoadingState) => !signal.aborted &&
    state.source === initial.source && state.selectedFilePath === initial.selectedFilePath &&
    state.messagesGeneration === initial.messagesGeneration;
}

const waitForPage = () => new Promise((resolve) => setTimeout(resolve, 80));

/** Load both sides of the initial window, even after resuming mid-session. */
export async function loadAllMessages(
  getState: () => MessageLoadingState,
  signal: AbortSignal,
) {
  const initial = getState();
  if (!initial.selectedFilePath) return;
  const isCurrent = sameWindow(initial, signal);

  while (true) {
    const state = getState();
    if (!isCurrent(state)) return;
    if (state.messagesLoading) {
      await waitForPage();
      continue;
    }
    const older = state.messagesHasMore;
    if (!older && (!state.messagesHasNewer || state.loadedEnd >= initial.messagesTotal)) return;
    if (older) await state.loadMoreMessages(BULK_PAGE_SIZE);
    else await state.loadNewerMessages(BULK_PAGE_SIZE);
    const after = getState();
    if (!isCurrent(after) || (older ? after.loadedStart >= state.loadedStart : after.loadedEnd <= state.loadedEnd)) return;
  }
}

/**
 * Extend a window that fell behind the end of the session. A window ending
 * before `from` is left alone: the reader is looking at an earlier part.
 * Resolves to true when messages were loaded and the end was reached.
 */
export async function loadToTail(
  getState: () => MessageLoadingState,
  from: number,
  signal: AbortSignal,
  maxPages = MAX_CATCH_UP_PAGES,
): Promise<boolean> {
  const initial = getState();
  if (!initial.selectedFilePath) return false;
  const isCurrent = sameWindow(initial, signal);
  let pages = 0;

  while (true) {
    const state = getState();
    if (!isCurrent(state)) return false;
    if (state.messagesLoading) {
      await waitForPage();
      continue;
    }
    if (!state.messagesHasNewer) return pages > 0;
    if (pages >= maxPages || state.loadedEnd < from) return false;
    await state.loadNewerMessages(BULK_PAGE_SIZE);
    pages++;
    const after = getState();
    if (!isCurrent(after) || after.loadedEnd <= state.loadedEnd) return false;
  }
}
