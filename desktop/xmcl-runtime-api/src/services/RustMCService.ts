import { GenericEventEmitter } from '../events'
import { ServiceKey } from './Service'

/**
 * Rust 重写的 Minecraft 客户端 / 服务端的下载、安装与启动。
 *
 * 这些东西跟 Java 版实例没有任何关系：不用 Java、不读 `.minecraft`。
 * 区别在于服务端是我们能直接动手的裸二进制，客户端官方只发安装包，
 * 所以这里多做一步：下载安装包 → 静默装进启动器的受控目录 → 由启动器
 * 接管进程，而不是把安装包丢给系统就撒手不管。
 */
export interface RustMCClientState {
  running: boolean
  pid?: number
  startedAt?: number
  /** 最近一次退出的退出码；信号终止时为 null，未退出过为 undefined */
  exitCode?: number | null
}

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
  /** 安装包（或 AppImage）已下载 */
  downloaded: boolean
  /** 已装好，`executable` 可用 */
  installed: boolean
  /** 安装后的主程序绝对路径 */
  executable?: string
  state: RustMCClientState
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
  'rust-mc-client-log': { id: string; lines: string[] }
  'rust-mc-client-state': { id: string; state: RustMCClientState }
  'rust-mc-server-log': { lines: string[] }
  'rust-mc-server-state': RustMCServerState
}

export interface RustMCService extends GenericEventEmitter<RustMCServiceEventMap> {
  listClients(): Promise<RustMCClient[]>
  /**
   * 下载安装包并装进受控目录（Windows 静默安装、Linux 赋权、macOS 挂载 dmg 拷 .app）。
   * force 为真时先删掉旧安装再重来。
   */
  installClient(id: string, options?: { force?: boolean }): Promise<RustMCClient>
  /** 由启动器启动客户端，接管 stdout/stderr 与退出 */
  startClient(id: string): Promise<RustMCClientState>
  stopClient(id: string): Promise<RustMCClientState>
  /** 最近的控制台输出（最多 500 行） */
  getClientLog(id: string): Promise<string[]>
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
