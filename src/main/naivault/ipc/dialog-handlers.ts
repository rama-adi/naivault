import { dialog } from 'electron'
import { existsSync } from 'node:fs'
import type {
  CheckVaultPathsExistRequest,
  CheckVaultPathsExistResponse,
  SelectImportFileResponse,
  SelectVaultPathResponse
} from '../../../shared'

export async function selectCreateVaultPath(): Promise<SelectVaultPathResponse> {
  const result = await dialog.showSaveDialog({
    title: 'Create NaiVault Vault',
    defaultPath: 'naivault.naivl',
    filters: [{ name: 'NaiVault vaults', extensions: ['naivl'] }],
    properties: ['createDirectory', 'showOverwriteConfirmation']
  })
  return { vaultPath: result.canceled ? null : (result.filePath ?? null) }
}

export async function selectOpenVaultPath(): Promise<SelectVaultPathResponse> {
  const result = await dialog.showOpenDialog({
    title: 'Open NaiVault Vault',
    properties: ['openFile'],
    filters: [{ name: 'NaiVault vaults', extensions: ['naivl'] }]
  })
  return { vaultPath: result.canceled ? null : (result.filePaths[0] ?? null) }
}

export function checkVaultPathsExist(
  request: CheckVaultPathsExistRequest
): CheckVaultPathsExistResponse {
  const existing = request.vaultPaths.filter(
    (vaultPath) => typeof vaultPath === 'string' && vaultPath.length > 0 && existsSync(vaultPath)
  )
  return { existing }
}

export async function selectImportFile(): Promise<SelectImportFileResponse> {
  const result = await dialog.showOpenDialog({
    properties: ['openFile'],
    filters: [{ name: 'PNG images with NovelAI metadata', extensions: ['png'] }]
  })
  return { filePath: result.canceled ? null : (result.filePaths[0] ?? null) }
}
