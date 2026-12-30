// SPDX-License-Identifier: LicenseRef-MITNC-1.0

// A review is accepted only for the precise draft revision, file and project
// that issued the request. Restoring the earlier text still requires a fresh
// preview, because the earlier review has already been superseded.
export function takeDraftSnapshot(state) {
  return { project: state.info?.project?.id, file: state.file,
    revision: state.file?.revision, draft: state.draft, version: state.draftVersion };
}
export function isCurrentDraft(state, snapshot) {
  return state.info?.project?.id === snapshot.project &&
    state.file === snapshot.file && state.file?.revision === snapshot.revision &&
    state.draft === snapshot.draft && state.draftVersion === snapshot.version;
}

export const isSourceLocked = state => state.pending.has('renameApply');
export function canClearBatchDraft(state, version) {
  return state.draftVersion === version;
}
