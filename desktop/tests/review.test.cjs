// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const test = require('node:test');
const assert = require('node:assert/strict');

test('a diff returned after typing, reverting, reopening, or project switching is stale', async () => {
  const { takeDraftSnapshot,isCurrentDraft } = await import('../src/review-state.mjs');
  const state = { info:{project:{id:'first'}},file:{path:'src/a.py',revision:'on-disk'},
    draft:'first proposed edit',draftVersion:0 };
  const sent = takeDraftSnapshot(state);
  let resolve;
  const pending = new Promise(r=>{resolve=r;});
  const accepted = pending.then(result=>isCurrentDraft(state,sent)?result:null);
  state.draft='new text while the backend was working';
  state.draftVersion++;
  resolve({token:'token-one',diff:'first proposed edit'});
  assert.equal(await accepted,null);
  state.draft=sent.draft;
  state.draftVersion++;
  assert.equal(isCurrentDraft(state,sent),false);
  const fresh=takeDraftSnapshot(state);
  assert.equal(isCurrentDraft(state,fresh),true);
  state.file={...state.file};
  assert.equal(isCurrentDraft(state,fresh),false);
  const reopened=takeDraftSnapshot(state);
  state.info.project.id='another';
  assert.equal(isCurrentDraft(state,reopened),false);
});
