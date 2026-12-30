// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const { contextBridge, ipcRenderer } = require('electron');
const names = ['info','chooseProject','chooseEngine','openRecent','forgetRecent','list','read',
  'preview','save','undo','index','cancelIndex','cancelQuery','status','search','map','symbol',
  'impact','fileSummary','readSymbol','nodeContext','deep','phase','renamePreview','renameApply','renameUndo','diagnostics','agentConfig','copyAgentConfig'];
const exposed = Object.fromEntries(names.map(name => [name, async data => {
  const result = await ipcRenderer.invoke('desktop:call', name, data);
  if (!result.ok) throw Error(result.error);
  return result.value;
}]));
exposed.onProgress = handler => {
  const listener = (_event, data) => handler(data);
  ipcRenderer.on('desktop:progress', listener);
  return () => ipcRenderer.removeListener('desktop:progress', listener);
};
contextBridge.exposeInMainWorld('leindex', Object.freeze(exposed));
