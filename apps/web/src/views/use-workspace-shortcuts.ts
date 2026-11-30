import { useEffect } from "react";

interface WorkspaceShortcuts {
  modal: boolean;
  paletteOpen: boolean;
  hasSelection: boolean;
  togglePalette(): void;
  toggleProperties(): void;
  newDocument(): void;
  trashSelection(): void;
  dismiss(): void;
}

export function useWorkspaceShortcuts(shortcuts: WorkspaceShortcuts) {
  useEffect(() => {
    const handle = (e: KeyboardEvent) => {
      if (shortcuts.modal) return;
      const meta = e.metaKey || e.ctrlKey;
      const key = e.key.toLowerCase();
      const target = e.target instanceof HTMLElement ? e.target : null;
      if (meta && key === "k") { e.preventDefault(); shortcuts.togglePalette(); }
      else if (meta && key === "i") { e.preventDefault(); shortcuts.toggleProperties(); }
      else if (meta && key === "n") { e.preventDefault(); shortcuts.newDocument(); }
      else if (!shortcuts.paletteOpen && shortcuts.hasSelection && (key === "delete" || key === "backspace")) {
        if (!target?.isContentEditable && !target?.matches("input,textarea")) {
          e.preventDefault();
          shortcuts.trashSelection();
        }
      } else if (key === "escape" && !shortcuts.paletteOpen && !e.defaultPrevented &&
          !target?.isContentEditable && !target?.closest("input, textarea, .cm-content, .cm-panel")) {
        shortcuts.dismiss();
      }
    };
    window.addEventListener("keydown", handle);
    return () => window.removeEventListener("keydown", handle);
  }, [shortcuts]);
}
