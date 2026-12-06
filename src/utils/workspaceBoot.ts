import type { WorkspaceBootPayload } from "../types/models";

export function shouldResumeInitialSync(
  payload: Pick<WorkspaceBootPayload, "bootstrap" | "pendingInitialSync"> & {
    security: Pick<WorkspaceBootPayload["security"], "isLocked" | "recoveryMode">;
  },
): boolean {
  return (
    payload.pendingInitialSync && !payload.bootstrap && !payload.security.isLocked && !payload.security.recoveryMode
  );
}
