'use strict';
const { contextBridge, ipcRenderer } = require('electron');

contextBridge.exposeInMainWorld('glass', {
  info: () => ipcRenderer.invoke('app:info'),
  listSources: () => ipcRenderer.invoke('sources:list'),
  selectSource: (id, withAudio) => ipcRenderer.invoke('sources:select', id, withAudio),
  minimize: () => ipcRenderer.send('win:minimize'),
  maximize: () => ipcRenderer.send('win:maximize'),
  close: () => ipcRenderer.send('win:close'),
  fullscreen: on => ipcRenderer.send('win:fullscreen', on),
  onWinState: cb => ipcRenderer.on('win:state', (_e, s) => cb(s)),
});
