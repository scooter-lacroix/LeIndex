// SPDX-License-Identifier: LicenseRef-MITNC-1.0
const { app, BrowserWindow, ipcMain, dialog, protocol, session, clipboard } = require('electron');
const fs = require('node:fs/promises');
const path = require('node:path');
const { WorkspaceService } = require('./service.cjs');

const URL = 'leindex://desktop/index.html';
const FILES = new Map([
  ['/index.html','text/html; charset=UTF-8'], ['/renderer.mjs','text/javascript; charset=UTF-8'],
  ['/ui.css','text/css; charset=UTF-8'], ['/review-state.mjs','text/javascript; charset=UTF-8']
]);
const CSP = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; " +
  "connect-src 'none'; object-src 'none'; frame-src 'none'; frame-ancestors 'none'; form-action 'none'; base-uri 'none'";
const OPS = new Set(['info','openRecent','forgetRecent','list','read','preview','save','undo','index',
  'cancelIndex','cancelQuery','status','search','map','symbol','impact','fileSummary','readSymbol','nodeContext','deep','phase','renamePreview','renameApply','renameUndo','diagnostics','agentConfig']);
protocol.registerSchemesAsPrivileged([{ scheme: 'leindex', privileges: { standard: true, secure: true, corsEnabled: true, supportFetchAPI: true } }]);

let win, service, dialogOpen = false;
async function guardedDialog(action) {
  if (dialogOpen) throw Error('Complete the open dialog first.');
  dialogOpen = true;
  try { return await action(); } finally { dialogOpen = false; }
}
async function confirm(message, detail) {
  return guardedDialog(async () => (await dialog.showMessageBox(win, {
    type: 'warning', title: 'LeIndex Desktop', message, detail,
    buttons: ['Cancel', 'Confirm'], defaultId: 0, cancelId: 0, noLink: true,
  })).response === 1);
}

if (!app.requestSingleInstanceLock()) app.quit();
else {
  app.on('second-instance', () => { if (win?.isMinimized()) win.restore(); win?.focus(); });
  app.whenReady().then(async () => {
    service = new WorkspaceService(app.getPath('userData'), progress => {
      if (win && !win.isDestroyed()) win.webContents.send('desktop:progress', progress);
    });
    await service.initialize(process.env.LEINDEX_DESKTOP_BINARY);
    session.defaultSession.setPermissionRequestHandler((_wc, _permission, callback) => callback(false));
    session.defaultSession.setPermissionCheckHandler(() => false);
    session.defaultSession.on('will-download', event => event.preventDefault());
    protocol.handle('leindex', async req => {
      const location = new globalThis.URL(req.url);
      const type = FILES.get(location.pathname);
      if (req.method !== 'GET' || location.hostname !== 'desktop' || !type || location.search || location.hash)
        return new Response('', { status: 404 });
      return new Response(await fs.readFile(path.join(__dirname, location.pathname.slice(1))), {
        headers: { 'content-type': type, 'content-security-policy': CSP, 'x-content-type-options': 'nosniff' }
      });
    });
    ipcMain.handle('desktop:call', async (event, op, data) => {
      if (!win || event.sender !== win.webContents || event.senderFrame !== win.webContents.mainFrame ||
          event.senderFrame.url !== URL) return { ok: false, error: 'Request did not originate in LeIndex Desktop.' };
      try {
        let value;
        if (op === 'chooseProject' || op === 'chooseEngine') {
          const pickingProject = op === 'chooseProject';
          const result = await guardedDialog(() => dialog.showOpenDialog(win, {
            title: pickingProject ? 'Open a project folder' : 'Choose the installed LeIndex executable',
            properties: [pickingProject ? 'openDirectory' : 'openFile']
          }));
          value = result.canceled ? null :
            await (pickingProject ? service.open(result.filePaths[0]) : service.useEngine(result.filePaths[0]));
        } else if (op === 'copyAgentConfig') {
          const config = await service.invoke('agentConfig', data);
          clipboard.writeText(JSON.stringify(config, null, 2));
          value = true;
        } else {
          if (!OPS.has(op)) throw Error('Unknown desktop action.');
          value = await service.invoke(op, data, confirm);
        }
        return { ok: true, value };
      } catch (e) { return { ok: false, error: String(e?.message || 'Desktop action failed.').slice(0, 2300) }; }
    });
    const openWindow = () => {
      win = new BrowserWindow({
        title: 'LeIndex Desktop', width: 1390, height: 900, minWidth: 750, minHeight: 570,
        show: false, backgroundColor: '#111922', autoHideMenuBar: true,
        webPreferences: { preload: path.join(__dirname,'preload.cjs'), contextIsolation: true,
          sandbox: true, nodeIntegration: false, webSecurity: true, devTools: !app.isPackaged }
      });
      win.webContents.setWindowOpenHandler(() => ({ action: 'deny' }));
      win.webContents.on('will-navigate', event => event.preventDefault());
      win.webContents.on('will-attach-webview', event => event.preventDefault());
      win.webContents.on('will-prevent-unload', event => {
        const selection = dialog.showMessageBoxSync(win, {
          type: 'warning', message: 'Discard the unsaved draft and close LeIndex Desktop?',
          buttons: ['Keep editing', 'Discard and close'], defaultId: 0, cancelId: 0, noLink: true
        });
        if (selection === 1) event.preventDefault();
      });
      win.webContents.on('render-process-gone', (_e, detail) => {
        console.error('LeIndex renderer exited:', detail.reason);
        if (detail.reason !== 'clean-exit') app.quit();
      });
      win.on('ready-to-show', () => win.show());
      win.on('closed', () => { win = null; });
      win.loadURL(URL).catch(error => { console.error(error); app.quit(); });
    };
    openWindow();
    app.on('activate', () => { if (!win) openWindow(); });
  }).catch(error => {
    console.error('LeIndex Desktop failed to start:', error.message);
    dialog.showErrorBox('LeIndex Desktop', 'Desktop startup failed: ' + error.message);
    app.exit(1);
  });
  app.on('window-all-closed', () => { if (process.platform !== 'darwin') app.quit(); });
  app.on('will-quit', () => service?.close());
}
