export const naivaultIpcChannels = {
  createVault: 'naivault:vault:create',
  openVault: 'naivault:vault:open',
  migrateVaultSchema: 'naivault:vault:migrate-schema',
  migrateVaultSchemaProgress: 'naivault:vault:migrate-schema:progress',
  rebuildTags: 'naivault:tags:rebuild',
  rebuildTagsProgress: 'naivault:tags:rebuild:progress',
  closeVault: 'naivault:vault:close',
  getSession: 'naivault:session:get',
  connectRemoteVault: 'naivault:remote:connect',
  scanRemoteVaults: 'naivault:remote:scan',
  getVaultServer: 'naivault:server:get',
  startVaultServer: 'naivault:server:start',
  stopVaultServer: 'naivault:server:stop',
  updateVaultServerAccess: 'naivault:server:access:update',
  lockVaultServer: 'naivault:server:lock',
  unlockVaultServer: 'naivault:server:unlock',
  getVaultCompression: 'naivault:vault:compression:get',
  compressVault: 'naivault:vault:compression:run',
  compressVaultProgress: 'naivault:vault:compression:progress',
  loadThumbnailPage: 'naivault:thumbnails:page',
  loadCaptions: 'naivault:captions:list',
  loadTagSummaries: 'naivault:tags:list',
  loadCategories: 'naivault:categories:list',
  loadFullImage: 'naivault:image:full',
  loadImageMetadata: 'naivault:image:metadata',
  copyFullImage: 'naivault:image:copy-full',
  insertImage: 'naivault:image:insert',
  deleteImage: 'naivault:image:delete',
  addCategory: 'naivault:categories:add',
  deleteCategory: 'naivault:categories:delete',
  assignCategory: 'naivault:categories:assign',
  selectCreateVaultPath: 'naivault:vault:select-create-path',
  selectOpenVaultPath: 'naivault:vault:select-open-path',
  checkVaultPathsExist: 'naivault:vault:check-paths-exist',
  selectImportFile: 'naivault:import:select-file',
  previewImport: 'naivault:import:preview',
  importImageFile: 'naivault:import:image-file',
  selectImportFiles: 'naivault:import:select-files',
  selectBulkIngestFolder: 'naivault:bulk:select-folder',
  previewBulkIngestFiles: 'naivault:bulk:preview-files',
  trashBulkIngestSources: 'naivault:bulk:trash-sources',
  createBulkIngestFolder: 'naivault:bulk:create-folder',
  openBulkIngestFolder: 'naivault:bulk:open-folder',
  scanBulkIngestFolder: 'naivault:bulk:scan-folder',
  cleanupBulkIngestFolder: 'naivault:bulk:cleanup-folder',
  dropFilesToBulkIngestFolder: 'naivault:bulk:drop-files',
  watchVaultChanges: 'naivault:vault:changed:watch',
  unwatchVaultChanges: 'naivault:vault:changed:unwatch',
  vaultChanged: 'naivault:vault:changed',
  sessionLost: 'naivault:session:lost',
  listNovelAiDownloads: 'naivault:novelai:list-downloads',
  clearNovelAiDownloads: 'naivault:novelai:clear-downloads',
  getNovelAiConfig: 'naivault:novelai:get-config',
  setNovelAiConfig: 'naivault:novelai:set-config',
  insertNovelAiImages: 'naivault:novelai:insert-images',
  resolveNovelAiFileChooser: 'naivault:novelai:resolve-file-chooser',
  novelAiDownloadUpdated: 'naivault:novelai:download-updated',
  novelAiFileChooserOpened: 'naivault:novelai:file-chooser-opened'
} as const

/** Pushed to subscribed renderers whenever the active vault mutates. */
export interface VaultChangedEvent {
  sessionId: string
}

/** The active vault became unusable without the user locking it (e.g. the engine crashed). */
export interface SessionLostEvent {
  sessionId: string
  reason: string
}
