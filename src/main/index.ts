import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { app, BrowserWindow, ipcMain, session, shell, type WebContents } from 'electron';
import { CurseForgeClient } from './cf/client';
import { Store } from './config';
import { registerIpc, scanLocalLoaderVersions } from './ipc';
import { Launcher } from './launcher';
import { canonicalMsVerificationUrl } from './mc/auth';
import { LoaderDiscovery } from './mc/loaders';
import { ModrinthClient } from './modrinth/client';
import { TaskManager } from './tasks';

// Production CSP is intentionally strict: no inline scripts, no external origins.
const PRODUCTION_CSP = [
  "default-src 'self'",
  "script-src 'self'",
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data: https:",
  "font-src 'self' data:",
  "connect-src 'self'",
  "object-src 'none'",
  "base-uri 'none'",
  "form-action 'none'",
  'frame-ancestors none',
].join('; ');

interface DevServerTarget {
  url: string;
  origin: string;
  port: number;
}

// Only accept the exact loopback dev URL explicitly passed by scripts/dev.mjs.
// Rejects arbitrary hosts, other local ports, file://, credentials, query strings,
// default/leading-zero ports and path prefixes that could bypass the origin check.
function parseDevServerUrl(raw: string | undefined): DevServerTarget | null {
  if (!raw) return null;
  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    console.error('[StarTrail] 无效的开发服务器 URL，已按生产 CSP 加载。');
    return null;
  }
  const port = Number(parsed.port);
  const valid =
    parsed.protocol === 'http:' &&
    parsed.hostname === '127.0.0.1' &&
    parsed.username === '' &&
    parsed.password === '' &&
    parsed.pathname === '/' &&
    parsed.search === '' &&
    parsed.hash === '' &&
    Number.isInteger(port) && port >= 1 && port <= 65535 &&
    String(port) === parsed.port;
  if (!valid) {
    console.error('[StarTrail] VITE_DEV_SERVER_URL 仅允许 http://127.0.0.1:<有效端口>/，已按生产 CSP 加载。');
    return null;
  }
  const origin = `http://127.0.0.1:${port}`;
  return { url: `${origin}/`, origin, port };
}

// Dev-only relaxation for Vite's inline React Refresh preamble and HMR WebSocket.
// Production CSP is returned verbatim whenever no valid dev URL was provided.
function effectiveCsp(dev: DevServerTarget | null): string {
  if (!dev) return PRODUCTION_CSP;
  return [
    "default-src 'self'",
    "script-src 'self' 'unsafe-inline'",
    "style-src 'self' 'unsafe-inline'",
    "img-src 'self' data: https:",
    "font-src 'self' data:",
    `connect-src 'self' ${dev.origin} ws://127.0.0.1:${dev.port}`,
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'none'",
    'frame-ancestors none',
  ].join('; ');
}

let mainWindow: BrowserWindow | null = null;
let store: Store;
let tasks: TaskManager;
let launcher: Launcher;
let devTarget: DevServerTarget | null = null;
let bundledFileRoot = '';

function isAllowedNavigation(url: string): boolean {
  try {
    const parsed = new URL(url);
    if (devTarget) {
      // Dev mode: only the explicitly passed loopback dev origin; never file:// or external URLs.
      return parsed.protocol === 'http:' && parsed.origin === devTarget.origin;
    }
    // Production mode: only files inside this app's own bundled dist-renderer directory.
    if (parsed.protocol !== 'file:' || !bundledFileRoot) return false;
    return fileURLToPath(parsed).startsWith(bundledFileRoot);
  } catch {
    return false;
  }
}

function installNavigationGuard(contents: WebContents): void {
  const guard = (event: Electron.Event, url: string) => {
    if (!isAllowedNavigation(url)) event.preventDefault();
  };
  contents.on('will-navigate', guard);
  contents.on('will-redirect', guard);
  contents.on('will-frame-navigate', (event) => {
    if (!isAllowedNavigation(event.url)) event.preventDefault();
  });
}

function createWindow(): void {
  mainWindow = new BrowserWindow({
    width: 1320,
    height: 840,
    minWidth: 960,
    minHeight: 620,
    title: '星轨启动器 · StarTrail',
    backgroundColor: '#10151f',
    show: false,
    autoHideMenuBar: true,
    webPreferences: {
      preload: path.join(__dirname, '..', 'preload', 'index.js'),
      contextIsolation: true,
      nodeIntegration: false,
      sandbox: true,
      webSecurity: true,
      allowRunningInsecureContent: false,
      spellcheck: false,
    },
  });

  mainWindow.once('ready-to-show', () => mainWindow?.show());
  mainWindow.webContents.setWindowOpenHandler(() => ({ action: 'deny' }));

  if (devTarget) {
    void mainWindow.loadURL(devTarget.url);
  } else {
    void mainWindow.loadFile(path.join(__dirname, '..', '..', 'dist-renderer', 'index.html'));
  }

  mainWindow.on('closed', () => {
    mainWindow = null;
  });
}

app.on('web-contents-created', (_event, contents) => {
  contents.setWindowOpenHandler(() => ({ action: 'deny' }));
  installNavigationGuard(contents);
});

if (!app.requestSingleInstanceLock()) {
  app.quit();
} else {
  app.on('second-instance', () => {
    if (mainWindow) {
      if (mainWindow.isMinimized()) mainWindow.restore();
      mainWindow.focus();
    }
  });

  app.whenReady().then(() => {
    // Packaged apps must never read VITE_DEV_SERVER_URL (env injection guard).
    devTarget = app.isPackaged ? null : parseDevServerUrl(process.env.VITE_DEV_SERVER_URL);
    const rendererDir = path.resolve(app.getAppPath(), 'dist-renderer');
    bundledFileRoot = rendererDir.endsWith(path.sep) ? rendererDir : `${rendererDir}${path.sep}`;
    const csp = effectiveCsp(devTarget);

    session.defaultSession.webRequest.onHeadersReceived((details, callback) => {
      callback({
        responseHeaders: {
          ...details.responseHeaders,
          'Content-Security-Policy': [csp],
        },
      });
    });

    store = new Store();
    tasks = new TaskManager();
    tasks.setConcurrency(store.getSettings().downloadConcurrency);
    launcher = new Launcher(store.roots);
    const cf = new CurseForgeClient(store);
    const modrinth = new ModrinthClient();
    const discovery = new LoaderDiscovery(store.roots);

    tasks.on('update', (task) => mainWindow?.webContents.send('event:taskUpdate', task));
    launcher.on('log', (entry) => mainWindow?.webContents.send('event:logAppend', entry));
    launcher.on('exit', (info) => mainWindow?.webContents.send('event:instanceExit', info));

    registerIpc({
      store, tasks, launcher, cf, modrinth, discovery,
      getWindow: () => mainWindow,
    });

    // Restrict external browser opening to the official Microsoft device-code verification URL.
    ipcMain.handle('app:openMsVerification', async (_e, rawUrl: unknown) => {
      if (typeof rawUrl !== 'string') return false;
      const target = canonicalMsVerificationUrl(rawUrl);
      if (!target) {
        // Never log the rejected URL (it may contain credentials or tokens).
        console.warn('[StarTrail] 已拒绝非官方微软验证地址；仅允许 HTTPS 的 microsoft.com/link、microsoft.com/devicelogin 与 login.microsoftonline.com。');
        return false;
      }
      try {
        await shell.openExternal(target);
        return true;
      } catch {
        console.error('[StarTrail] 打开微软验证页面失败；请在浏览器手动打开界面显示的官方验证地址。');
        return false;
      }
    });

    try {
      scanLocalLoaderVersions(store);
    } catch {
      // ignore startup scan errors
    }

    createWindow();

    app.on('activate', () => {
      if (BrowserWindow.getAllWindows().length === 0) createWindow();
    });
  });

  app.on('before-quit', () => {
    tasks?.cancelAll();
    launcher?.stopAll();
  });
  app.on('window-all-closed', () => {
    if (process.platform !== 'darwin') app.quit();
  });
}
