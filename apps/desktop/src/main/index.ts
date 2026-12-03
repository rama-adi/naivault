import {
  app,
  dialog,
  shell,
  BrowserWindow,
  ipcMain,
  nativeTheme,
  protocol,
  safeStorage,
  session
} from 'electron'
import { join } from 'path'
import { electronApp, optimizer, is } from '@electron-toolkit/utils'
import icon from '../../resources/icon.png?asset'
import { installAppMenu } from './app-menu'
import { createMainDependencies } from './composition'
import { createFileDeviceCredentialStore } from './naivault/device-credentials'
import { registerNaiVaultIpcHandlers } from './naivault/ipc'
import { NovelAiConfigStore } from './naivault/novelai/config-store'
import { NovelAiController } from './naivault/novelai/controller'
import {
  applyNovelAiGuestPolicy,
  configureNovelAiSession,
  hardenWebviewAttach
} from './naivault/novelai/guest-policy'
import { naivaultIpcChannels } from '../shared/types/ipc'
import { NOVELAI_PARTITION } from '../shared/types/novelai-embed'
import {
  FULL_IMAGE_PROTOCOL,
  registerFullImageProtocol
} from './naivault/protocols/full-image-protocol'

protocol.registerSchemesAsPrivileged([
  {
    scheme: FULL_IMAGE_PROTOCOL,
    privileges: {
      standard: true,
      secure: true,
      supportFetchAPI: true
    }
  }
])

function createWindow(): void {
  // Create the browser window.
  const windowOptions: Electron.BrowserWindowConstructorOptions = {
    width: 900,
    height: 670,
    show: false,
    backgroundColor: nativeTheme.shouldUseDarkColors ? '#252525' : '#ffffff',
    autoHideMenuBar: true,
    webPreferences: {
      preload: join(__dirname, '../preload/index.js'),
      sandbox: false,
      // Hosts the embedded NovelAI page; every attach is vetted by hardenWebviewAttach.
      webviewTag: true
    }
  }
  if (process.platform === 'darwin') {
    windowOptions.titleBarStyle = 'hiddenInset'
    // Centred on the tab strip's labels (src/renderer/src/routes/tabs/tab-bar.tsx).
    windowOptions.trafficLightPosition = { x: 14, y: 15 }
  }
  if (process.platform === 'linux') {
    windowOptions.icon = icon
  }
  const mainWindow = new BrowserWindow(windowOptions)

  mainWindow.on('ready-to-show', () => {
    mainWindow.show()
  })

  const broadcastFullscreen = (fullscreen: boolean): void => {
    if (mainWindow.isDestroyed()) return
    mainWindow.webContents.send('window:fullscreen-changed', fullscreen)
  }
  mainWindow.on('enter-full-screen', () => broadcastFullscreen(true))
  mainWindow.on('leave-full-screen', () => broadcastFullscreen(false))
  mainWindow.webContents.on('did-finish-load', () => {
    broadcastFullscreen(mainWindow.isFullScreen())
  })

  mainWindow.webContents.on('will-attach-webview', hardenWebviewAttach)

  mainWindow.webContents.setWindowOpenHandler((details) => {
    shell.openExternal(details.url)
    return { action: 'deny' }
  })

  // HMR for renderer base on electron-vite cli.
  // Load the remote URL for development or the local html file for production.
  if (is.dev && process.env['ELECTRON_RENDERER_URL']) {
    mainWindow.loadURL(process.env['ELECTRON_RENDERER_URL'])
  } else {
    mainWindow.loadFile(join(__dirname, '../renderer/index.html'))
  }
}

// This method will be called when Electron has finished
// initialization and is ready to create browser windows.
// Some APIs can only be used after this event occurs.
// Vault session service. Assigned once the app is ready; the quit hook
// below uses it to release vault ports deterministically.
let sessionService: ReturnType<typeof registerNaiVaultIpcHandlers> | undefined

app.whenReady().then(async () => {
  // Set app user model id for windows
  electronApp.setAppUserModelId('com.electron')

  // Default open or close DevTools by F12 in development
  // and ignore CommandOrControl + R in production.
  // see https://github.com/alex8088/electron-toolkit/tree/master/packages/utils
  app.on('browser-window-created', (_, window) => {
    optimizer.watchWindowShortcuts(window)
  })

  installAppMenu()

  // IPC test
  ipcMain.on('ping', () => console.log('pong'))
  ipcMain.handle('window:is-fullscreen', (event) => {
    const window = BrowserWindow.fromWebContents(event.sender)
    return window?.isFullScreen() ?? false
  })
  const dependencies = await createMainDependencies({
    isPackaged: app.isPackaged,
    env: process.env,
    serverPortFile: join(app.getPath('userData'), 'server-port.json')
  })
  const broadcast = <T>(channel: string, payload: T): void => {
    for (const window of BrowserWindow.getAllWindows()) {
      if (!window.isDestroyed()) window.webContents.send(channel, payload)
    }
  }
  const novelai = new NovelAiController({
    config: new NovelAiConfigStore(join(app.getPath('userData'), 'novelai.json')),
    tempRoot: join(app.getPath('temp'), 'naivault-novelai'),
    emit: (download) => broadcast(naivaultIpcChannels.novelAiDownloadUpdated, download),
    emitFileChooser: (chooser) => broadcast(naivaultIpcChannels.novelAiFileChooserOpened, chooser),
    chooseSystemFiles: async (multiple) => {
      const owner = BrowserWindow.getFocusedWindow() ?? BrowserWindow.getAllWindows()[0]
      const properties: ('openFile' | 'multiSelections')[] = multiple
        ? ['openFile', 'multiSelections']
        : ['openFile']
      const result = owner
        ? await dialog.showOpenDialog(owner, { properties })
        : await dialog.showOpenDialog({ properties })
      return result.canceled ? [] : result.filePaths
    }
  })
  // Every <webview> guest is the NovelAI page; lock down where it can go and what it opens.
  app.on('web-contents-created', (_event, contents) => {
    if (contents.getType() !== 'webview') return
    applyNovelAiGuestPolicy(contents, shell)
    novelai.attachGuest(contents)
  })
  const service = registerNaiVaultIpcHandlers(
    ipcMain,
    dependencies.createLocalBackend,
    dependencies.nativeApis,
    {
      novelai,
      broadcast,
      // Device keys from pairing with remote vaults, encrypted with the OS keychain.
      deviceCredentials: createFileDeviceCredentialStore(
        join(app.getPath('userData'), 'remote-devices.json'),
        safeStorage
      )
    }
  )
  dependencies.bindSessions?.(service)
  novelai.bindVault(service)
  configureNovelAiSession(session.fromPartition(NOVELAI_PARTITION), novelai.downloads)
  sessionService = service
  registerFullImageProtocol(service)

  createWindow()

  app.on('activate', function () {
    // On macOS it's common to re-create a window in the app when the
    // dock icon is clicked and there are no other windows open.
    if (BrowserWindow.getAllWindows().length === 0) createWindow()
  })
})

// Quit when all windows are closed, except on macOS. There, it's common
// for applications and their menu bar to stay active until the user quits
// explicitly with Cmd + Q.
app.on('window-all-closed', () => {
  if (process.platform !== 'darwin') {
    app.quit()
  }
})

// Close every open vault while quitting so their LAN HTTP listeners and
// discovery responders shut down cleanly and their ports are free again.
// The OS reclaims sockets at process exit anyway; this just makes release
// deterministic and gives in-flight vault writes a chance to finish.
app.on('will-quit', () => {
  void sessionService?.closeAllVaults().catch(() => {
    // Nothing sensible left to do during teardown; process exit reclaims.
  })
})
