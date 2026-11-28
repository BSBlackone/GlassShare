'use strict';
const { app, BrowserWindow, ipcMain, desktopCapturer, session, screen } = require('electron');
const path = require('path');
const os = require('os');

// Alacsony késleltetés / jobb minőség
app.commandLine.appendSwitch('disable-renderer-backgrounding');
app.commandLine.appendSwitch('disable-background-timer-throttling');
app.commandLine.appendSwitch('disable-backgrounding-occluded-windows');
app.commandLine.appendSwitch('enable-features', 'WebRtcAllowH265Send,WebRtcAllowH265Receive,PlatformHEVCEncoderSupport');
app.commandLine.appendSwitch('force-fieldtrials', 'WebRTC-ZeroPlayoutDelay/min_pacing:0ms,max_decode_queue_size:1/');

let win;
let pendingSourceId = null;
let pendingAudio = true;

function createWindow() {
  win = new BrowserWindow({
    width: 1180,
    height: 760,
    minWidth: 900,
    minHeight: 600,
    frame: false,
    backgroundColor: '#0b0b1a',
    title: 'GlassShare',
    show: false,
    webPreferences: {
      preload: path.join(__dirname, 'preload.js'),
      contextIsolation: true,
      nodeIntegration: false,
      backgroundThrottling: false,
      autoplayPolicy: 'no-user-gesture-required',
    },
  });
  win.once('ready-to-show', () => win.show());
  win.loadFile(path.join(__dirname, 'renderer', 'index.html'));
  win.on('maximize', () => win.webContents.send('win:state', 'max'));
  win.on('unmaximize', () => win.webContents.send('win:state', 'normal'));
  win.on('enter-full-screen', () => win.webContents.send('win:state', 'full'));
  win.on('leave-full-screen', () => win.webContents.send('win:state', win.isMaximized() ? 'max' : 'normal'));
}

app.whenReady().then(() => {
  // getDisplayMedia() kérések kiszolgálása: a kiválasztott képernyő + rendszerhang (loopback)
  session.defaultSession.setDisplayMediaRequestHandler(async (request, callback) => {
    try {
      const sources = await desktopCapturer.getSources({ types: ['screen', 'window'] });
      const src = sources.find(s => s.id === pendingSourceId) || sources.find(s => s.id.startsWith('screen')) || sources[0];
      const res = { video: src };
      if (pendingAudio) res.audio = 'loopback';
      callback(res);
    } catch (e) {
      console.error(e);
      callback({});
    }
  }, { useSystemPicker: false });

  createWindow();
  app.on('activate', () => { if (BrowserWindow.getAllWindows().length === 0) createWindow(); });
});

ipcMain.handle('sources:list', async () => {
  const sources = await desktopCapturer.getSources({
    types: ['screen', 'window'],
    thumbnailSize: { width: 480, height: 270 },
    fetchWindowIcons: true,
  });
  const displays = screen.getAllDisplays();
  return sources
    .filter(s => s.name !== 'GlassShare')
    .map(s => {
      const d = displays.find(x => String(x.id) === s.display_id);
      return {
        id: s.id,
        name: s.name,
        type: s.id.startsWith('screen') ? 'screen' : 'window',
        thumbnail: s.thumbnail.toDataURL(),
        icon: s.appIcon ? s.appIcon.toDataURL() : null,
        size: d ? { width: Math.round(d.size.width * d.scaleFactor), height: Math.round(d.size.height * d.scaleFactor) } : null,
      };
    });
});

ipcMain.handle('sources:select', (_e, id, withAudio) => {
  pendingSourceId = id;
  pendingAudio = !!withAudio;
  return true;
});

ipcMain.handle('app:info', () => ({ hostname: os.hostname(), version: app.getVersion() }));

ipcMain.on('win:minimize', () => win && win.minimize());
ipcMain.on('win:maximize', () => { if (!win) return; win.isMaximized() ? win.unmaximize() : win.maximize(); });
ipcMain.on('win:close', () => win && win.close());
ipcMain.on('win:fullscreen', (_e, on) => win && win.setFullScreen(on === undefined ? !win.isFullScreen() : !!on));

app.on('window-all-closed', () => { if (process.platform !== 'darwin') app.quit(); });
