import type { FileDropTicketPayload } from "../types/models";

export interface EditorFileDropHandler {
  isInsideEditor: (logicalX: number, logicalY: number) => boolean;
  onDragHover: (logicalX: number, logicalY: number, active: boolean) => void;
  onDropFiles: (payload: FileDropTicketPayload) => Promise<boolean>;
}

let activeHandler: EditorFileDropHandler | null = null;

export function registerEditorFileDropHandler(handler: EditorFileDropHandler): () => void {
  activeHandler = handler;
  return () => {
    if (activeHandler === handler) {
      activeHandler = null;
    }
  };
}

export function getActiveEditorFileDropHandler(): EditorFileDropHandler | null {
  return activeHandler;
}
