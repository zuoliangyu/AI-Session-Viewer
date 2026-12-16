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
  loadMoreMessages: () => Promise<void>;
  loadNewerMessages: () => Promise<void>;
}

/** Load both sides of the initial window, even after resuming mid-session. */
export async function loadAllMessages(
  getState: () => MessageLoadingState,
  signal: AbortSignal,
) {
  const initial = getState();
  if (!initial.selectedFilePath) return;
  const isCurrent = (state: MessageLoadingState) => !signal.aborted &&
    state.source === initial.source && state.selectedFilePath === initial.selectedFilePath &&
    state.messagesGeneration === initial.messagesGeneration;

  while (true) {
    const state = getState();
    if (!isCurrent(state)) return;
    if (state.messagesLoading) {
      await new Promise((resolve) => setTimeout(resolve, 80));
      continue;
    }
    const older = state.messagesHasMore;
    if (!older && (!state.messagesHasNewer || state.loadedEnd >= initial.messagesTotal)) return;
    if (older) await state.loadMoreMessages();
    else await state.loadNewerMessages();
    const after = getState();
    if (!isCurrent(after) || (older ? after.loadedStart >= state.loadedStart : after.loadedEnd <= state.loadedEnd)) return;
  }
}
