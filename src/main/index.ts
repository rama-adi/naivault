import { app, shell, BrowserWindow, ipcMain, nativeTheme, protocol } from 'electron'
import { join } from 'path'
import { electronApp, optimizer, is } from '@electron-toolkit/utils'
import icon from '../../resources/icon.png?asset'
import { NativeVaultBackend } from './naivault/backend'
import { registerNaiVaultIpcHandlers } from './naivault/ipc'
import type { NaiVaultSessionService } from './naivault/session'

const FULL_IMAGE_PROTOCOL = 'naivault-image'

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
  const mainWindow = new BrowserWindow({
    width: 900,
    height: 670,
    show: false,
    backgroundColor: nativeTheme.shouldUseDarkColors ? '#252525' : '#ffffff',
    autoHideMenuBar: true,
    ...(process.platform === 'darwin'
      ? { titleBarStyle: 'hiddenInset' as const, trafficLightPosition: { x: 16, y: 18 } }
      : {}),
    ...(process.platform === 'linux' ? { icon } : {}),
    webPreferences: {
      preload: join(__dirname, '../preload/index.js'),
      sandbox: false
    }
  })

  mainWindow.on('ready-to-show', () => {
    mainWindow.show()
  })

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
app.whenReady().then(() => {
  // Set app user model id for windows
  electronApp.setAppUserModelId('com.electron')

  // Default open or close DevTools by F12 in development
  // and ignore CommandOrControl + R in production.
  // see https://github.com/alex8088/electron-toolkit/tree/master/packages/utils
  app.on('browser-window-created', (_, window) => {
    optimizer.watchWindowShortcuts(window)
  })

  // IPC test
  ipcMain.on('ping', () => console.log('pong'))
  const sessionService = registerNaiVaultIpcHandlers(ipcMain, new NativeVaultBackend())
  registerFullImageProtocol(sessionService)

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

// In this file you can include the rest of your app's specific main process
// code. You can also put them in separate files and require them here.

function registerFullImageProtocol(service: NaiVaultSessionService): void {
  protocol.handle(FULL_IMAGE_PROTOCOL, async (request) => {
    const url = new URL(request.url)
    if (url.hostname !== 'full' && url.hostname !== 'thumbnail') {
      return new Response('Not found', { status: 404 })
    }
    const sessionId = url.searchParams.get('sessionId')
    const imageId = url.searchParams.get('imageId')
    if (!sessionId || !imageId) return new Response('Bad request', { status: 400 })

    if (url.hostname === 'thumbnail') {
      const page = await service.loadThumbnailPage({
        sessionId,
        imageIds: [imageId],
        limit: 1,
        includeThumbnailBytes: true
      })
      const thumbnail = page.items[0]
      if (!thumbnail) return new Response('Not found', { status: 404 })
      const body = Buffer.from(
        thumbnail.thumbnail.buffer,
        thumbnail.thumbnail.byteOffset,
        thumbnail.thumbnail.byteLength
      ) as unknown as BodyInit
      return new Response(body, {
        headers: {
          'content-type': thumbnail.mimeType,
          'cache-control': 'private, max-age=300'
        }
      })
    }

    const image = await service.loadFullImage({ sessionId, imageId })
    const body = Buffer.from(
      image.data.buffer,
      image.data.byteOffset,
      image.data.byteLength
    ) as unknown as BodyInit
    return new Response(body, {
      headers: {
        'content-type': image.mimeType,
        'cache-control': 'private, max-age=20'
      }
    })
  })
}
