/* eslint-disable camelcase */

export interface ReleaseFile {
  /**
   * The file name
   */
  name: string
  /**
   * The file download url
   */
  url: string
}

/**
 * The operations for the update electron app
 */
export const enum ElectronUpdateOperation {
  /**
   * Use electron auto updater to update
   */
  AutoUpdater = 'autoupdater',
  /**
   * Use asar incremental update
   */
  Asar = 'asar',
  /**
   * Ask user to manually update
   */
  Manual = 'manual',
  /**
   * Use appx update
   */
  Appx = 'appx',
  /**
   * Download the full installer from the CCL update service and run it.
   * (CCL 自有更新源：zh.ccl.caiwenjun.top/api/v1/update/check)
   */
  Ccl = 'ccl',
}

export interface ReleaseInfo {
  /**
   * The version name.
   */
  name: string
  /**
   * The version body. Might be markdown
   */
  body: string
  /**
   * The date string of the release
   */
  date: string
  /**
   * The files of the releases
   */
  files: Array<ReleaseFile>
  /**
   * Is this a new update compare to the current version.
   */
  newUpdate: boolean
  /**
   * The suggested operation for the update
   */
  operation: string
  /**
   * 服务端要求必须更新（不能跳过、弹窗关不掉）。只有 CCL 自定义更新器会带。
   */
  mandatory?: boolean
}

/** Explicit host limitation, independent of release discovery and update status.
 * Omitted by existing adapters to preserve their current behavior.
 */
export interface UpdateCapability {
  automatic: false
  reason: 'not-implemented' | 'not-configured'
}
