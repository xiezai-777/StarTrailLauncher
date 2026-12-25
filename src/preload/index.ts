import { contextBridge, ipcRenderer } from 'electron';

type Listener<T> = (payload: T) => void;

function on<T>(channel: string): (listener: Listener<T>) => () => void {
  return (listener) => {
    const wrapped = (_event: Electron.IpcRendererEvent, payload: T) => listener(payload);
    ipcRenderer.on(channel, wrapped);
    return () => ipcRenderer.removeListener(channel, wrapped);
  };
}

const api = {
  invoke: (channel: string, ...args: unknown[]): Promise<unknown> => {
    if (!/^[a-zA-Z]+:[a-zA-Z]+$/.test(channel)) {
      return Promise.reject(new Error('无效的 IPC 通道'));
    }
    return ipcRenderer.invoke(channel, ...args);
  },
  onTaskUpdate: on('event:taskUpdate'),
  onLogAppend: on('event:logAppend'),
  onInstanceExit: on('event:instanceExit'),
  onToast: on('event:toast'),
};

contextBridge.exposeInMainWorld('startrail', api);

export type StarTrailBridge = typeof api;
