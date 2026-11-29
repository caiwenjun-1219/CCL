import { GenericEventEmitter } from '../events'
import { ServiceKey } from './Service'

/**
 * Rust 重写的 Minecraft 客户端 / 服务端的下载与启动。
 *
 * 这些东西跟 Java 版实例没有任何关系：不用 Java、不读 `.minecraft`，
 * 就是把官方发的二进制下到本地然后跑起来，所以单独一个服务。
 */
export interface RustMCClient {
  /** `pomme` / `horizon` / `stevenarella` */
  id: string
  name: string
  description: string
  /** 官网或源码仓库 */
  homepage: string
  /** 当前平台是否有官方提供的现成二进制 */
  downloadable: boolean
  /** `downloadable === false` 时说明原因 */
  unavailableReason?: string
  /** 下载后的文件名 */
  fileName?: string
  /** 这一版的值不值得重新下（用 URL 里的 tag 近似，`latest` 表示总拿最新） */
  installed: boolean
  /** 已下载文件的绝对路径 */
  path?: string
}

export interface RustMCServerState {
  running: boolean
  pid?: number
  startedAt?: number
}

/** Pumpkin（Rust 写的 Minecraft 服务端）的本地状态 */
export interface RustMCServer {
  installed: boolean
  path?: string
  /** 至少启动过一次、已经生成配置文件 */
  initialized: boolean
  state: RustMCServerState
}

export interface RustMCProgress {
  /** 客户端 id，服务端用 `pumpkin` */
  id: string
  /** 已下载字节；总量未知时 total 为 0 */
  progress: number
  total: number
}

export interface RustMCServiceEventMap {
  'rust-mc-progress': RustMCProgress
  'rust-mc-server-log': { lines: string[] }
  'rust-mc-server-state': RustMCServerState
}

export interface RustMCService extends GenericEventEmitter<RustMCServiceEventMap> {
  listClients(): Promise<RustMCClient[]>
  /** force 为真时忽略已下载的文件，重新下 */
  installClient(id: string, options?: { force?: boolean }): Promise<RustMCClient>
  /** 运行已下载的安装包 / 可执行文件；macOS 上是打开 dmg */
  launchClient(id: string): Promise<void>
  openClientFolder(id: string): Promise<void>

  getServer(): Promise<RustMCServer>
  installServer(): Promise<RustMCServer>
  startServer(): Promise<RustMCServerState>
  stopServer(): Promise<RustMCServerState>
  /** 最近的控制台输出（最多 500 行） */
  getServerLog(): Promise<string[]>
  openServerFolder(): Promise<void>
}

export const RustMCServiceKey: ServiceKey<RustMCService> = 'RustMCService'
