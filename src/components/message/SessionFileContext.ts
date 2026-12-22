import { createContext } from "react";

/** The session file messages come from, where it isn't the one opened in the
 *  main view (split panes). Null: use the store's selected session. */
export const SessionFileContext = createContext<{ source: string; filePath: string } | null>(null);
