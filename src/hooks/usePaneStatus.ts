import { useShallow } from "zustand/react/shallow";
import { useChatStore, type ChatPaneState } from "../stores/chatStore";

/** What a page needs to know about a pane. Doesn't change with every streamed
 *  piece of text, so the page itself isn't rendered again for each. */
export function usePaneStatus(paneId: string) {
  return useChatStore(useShallow((state) => {
    const pane = state.panes[paneId] as ChatPaneState | undefined;
    const prompts = pane?.prompts ?? [];
    return {
      /** The newest approval or question the turn waits for. */
      prompt: prompts.length > 0 ? prompts[prompts.length - 1].prompt : null,
      turnId: pane?.turnId ?? 0,
      isStreaming: pane?.isStreaming ?? false,
      hasMessages: (pane?.messages.length ?? 0) > 0,
      model: pane?.model ?? null,
      /** The whole pane, once its turn has ended. */
      finished: pane && pane.completion !== null ? pane : undefined,
    };
  }));
}
