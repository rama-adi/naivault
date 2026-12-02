import { dialog, type Dialog } from 'electron'
import { existsSync } from 'node:fs'
import type {
  CheckVaultPathsExistRequest,
  CheckVaultPathsExistResponse,
  SelectImportFileResponse,
  SelectImportFilesResponse,
  SelectVaultPathResponse
} from '../../../shared'

/** The native dialog surface the vault path pickers depend on. */
export interface DialogApis {
  dialog: Pick<Dialog, 'showOpenDialog' | 'showSaveDialog'>
}

const defaultDialogApis: DialogApis = { dialog }

export async function selectCreateVaultPath(
  dialogApis: DialogApis = defaultDialogApis
): Promise<SelectVaultPathResponse> {
  const result = await dialogApis.dialog.showSaveDialog({
    title: 'Create NaiVault Vault',
    defaultPath: 'naivault.nvlhd',
    filters: [{ name: 'NaiVault vaults', extensions: ['nvlhd'] }],
    properties: ['createDirectory', 'showOverwriteConfirmation']
  })
  return { vaultPath: result.canceled ? null : (result.filePath ?? null) }
}

export async function selectOpenVaultPath(
  dialogApis: DialogApis = defaultDialogApis
): Promise<SelectVaultPathResponse> {
  const result = await dialogApis.dialog.showOpenDialog({
    title: 'Open NaiVault Vault',
    properties: ['openFile'],
    // Older .naivl vaults still open: the app upgrades them to .nvlhd.
    filters: [{ name: 'NaiVault vaults', extensions: ['nvlhd', 'naivl'] }]
  })
  return { vaultPath: result.canceled ? null : (result.filePaths[0] ?? null) }
}

export function checkVaultPathsExist(
  request: CheckVaultPathsExistRequest
): CheckVaultPathsExistResponse {
  const existing = request.vaultPaths.filter(
    (vaultPath) => vaultPath.length > 0 && existsSync(vaultPath)
  )
  return { existing }
}

export async function selectImportFile(
  dialogApis: DialogApis = defaultDialogApis
): Promise<SelectImportFileResponse> {
  const result = await dialogApis.dialog.showOpenDialog({
    properties: ['openFile'],
    filters: [{ name: 'PNG images with NovelAI metadata', extensions: ['png'] }]
  })
  return { filePath: result.canceled ? null : (result.filePaths[0] ?? null) }
}

export async function selectImportFiles(
  dialogApis: DialogApis = defaultDialogApis
): Promise<SelectImportFilesResponse> {
  const result = await dialogApis.dialog.showOpenDialog({
    title: 'Select images to import',
    properties: ['openFile', 'multiSelections'],
    filters: [{ name: 'PNG images with NovelAI metadata', extensions: ['png'] }]
  })
  return { filePaths: result.canceled ? [] : result.filePaths }
}
