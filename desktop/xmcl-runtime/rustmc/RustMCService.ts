import {
  RustMCClient,
  RustMCService as IRustMCService,
  RustMCServiceKey,
  RustMCServer,
  RustMCServerState,
} from '@xmcl/runtime-api'
import { download, ProgressTrackerSingle } from '@xmcl/file-transfer'
import { AnyError } from '@xmcl/utils'
import { ChildProcessWithoutNullStreams, spawn, spawnSync } from 'child_process'
import { chmod, mkdir, readdir, stat } from 'fs/promises'
import { join } from 'path'
import { Inject, LauncherAppKey } from '~/app'
import { AbstractService, ExposeServiceKey } from '~/service'
import { LauncherApp } from '../app/LauncherApp'

interface RemoteAsset {
  /** owner/repo */
  repo: string
  /** Release 里的资产名 */
  asset: string
}

interface ClientDefinition {
  id: string
  name: string
  description: string
  homepage: string
  /** key 是 `${platform}/${arch}`，例如 `win/x64` */
  assets: Record<string, RemoteAsset>
  /** 当前平台没有资产时的解释 */
  fallbackReason: string
}

/**
 * 目前只有 Pomme 提供各平台现成的安装包；Horizon 的发布仓库已不可访问，
 * stevenarella 从来没有官方二进制。后面两者只给官网/源码入口。
 */
const CLIENTS: ClientDefinition[] = [
  {
    id: 'pomme',
    name: 'Pomme',
    description: 'Rust 从零重写的 Minecraft: Java 版客户端，Vulkan 渲染，不需要 Java。',
    homepage: 'https://pomme.rs/',
    assets: {
      'win/x64': { repo: 'PommeMC/Client', asset: 'pomme-client-windows-x64-setup.exe' },
      'mac/arm64': { repo: 'PommeMC/Client', asset: 'pomme-client-macos-arm64.dmg' },
      'linux/x64': { repo: 'PommeMC/Client', asset: 'pomme-client-linux-x64-gnu.AppImage' },
    },
    fallbackReason: '官方目前只提供 Windows x64、macOS（Apple 芯片）、Linux x64 的安装包',
  },
  {
    id: 'horizon',
    name: 'Horizon',
    description: 'Rust 重写的 MC 客户端，自带启动器、模组和联机功能（Horizon 自己的生态）。',
    homepage: 'https://playhorizon.dev/download',
    assets: {},
    fallbackReason: '它的下载页没有公开直链，发布仓库也已不可访问，只能去官网下载',
  },
  {
    id: 'stevenarella',
    name: 'stevenarella',
    description: 'Rust 写的多版本客户端，支持 1.7.10 到 1.18.2，偏实验性质。',
    homepage: 'https://github.com/iceiix/stevenarella',
    assets: {},
    fallbackReason: '官方只发源码，需要安装 Rust 工具链自行编译',
  },
]

const SERVER_ID = 'pumpkin'
const SERVER_ASSETS: Record<string, RemoteAsset> = {
  'win/x64': { repo: 'Pumpkin-MC/Pumpkin', asset: 'pumpkin-X64-Windows.exe' },
  'win/arm64': { repo: 'Pumpkin-MC/Pumpkin', asset: 'pumpkin-ARM64-Windows.exe' },
  'mac/arm64': { repo: 'Pumpkin-MC/Pumpkin', asset: 'pumpkin-ARM64-macOS' },
  'linux/x64': { repo: 'Pumpkin-MC/Pumpkin', asset: 'pumpkin-X64-Linux' },
  'linux/arm64': { repo: 'Pumpkin-MC/Pumpkin', asset: 'pumpkin-ARM64-Linux' },
}

/** 国内直连 github.com 基本不通，先走自建反代，失败再直连 */
const PROXY_PREFIX = 'https://gh-proxy.caiwenjun.top/'
const LOG_LIMIT = 500

@ExposeServiceKey(RustMCServiceKey)
export class RustMCService extends AbstractService implements IRustMCService {
  private server?: ChildProcessWithoutNullStreams
  private serverState: RustMCServerState = { running: false }
  private serverLog: string[] = []
  private logBuffer: string[] = []
  private logTimer?: NodeJS.Timeout
  private pendingLine = ''

  constructor(@Inject(LauncherAppKey) app: LauncherApp) {
    super(app)
    app.registryDisposer(() => this.killServer())
    // 关掉启动器就把服务端一起收掉，否则子进程会一直挂着、主进程也退不干净
    app.on('window-all-closed', () => this.killServer())
  }

  private get root() {
    return this.getAppDataPath('rust-mc')
  }

  private get platformKey() {
    const os = this.app.platform.os
    return os === 'windows' ? 'win' : os === 'osx' ? 'mac' : 'linux'
  }

  private get archKey() {
    return process.arch === 'arm64' ? 'arm64' : process.arch === 'ia32' ? 'ia32' : 'x64'
  }

  private get platformArch() {
    return `${this.platformKey}/${this.archKey}`
  }

  private clientDir(id: string) {
    return join(this.root, id)
  }

  private async clientView(def: ClientDefinition): Promise<RustMCClient> {
    const asset = def.assets[this.platformArch]
    if (!asset) {
      return {
        id: def.id,
        name: def.name,
        description: def.description,
        homepage: def.homepage,
        downloadable: false,
        unavailableReason: def.fallbackReason,
        installed: false,
      }
    }
    const path = join(this.clientDir(def.id), asset.asset)
    const size = await stat(path).then((s) => s.size).catch(() => 0)
    return {
      id: def.id,
      name: def.name,
      description: def.description,
      homepage: def.homepage,
      downloadable: true,
      fileName: asset.asset,
      installed: size > 0,
      path: size > 0 ? path : undefined,
    }
  }

  async listClients() {
    return Promise.all(CLIENTS.map((def) => this.clientView(def)))
  }

  private urlsFor(asset: RemoteAsset) {
    const path = `${asset.repo}/releases/latest/download/${encodeURIComponent(asset.asset)}`
    return [`${PROXY_PREFIX}https://github.com/${path}`, `https://github.com/${path}`]
  }

  private async downloadAsset(id: string, asset: RemoteAsset, destination: string) {
    const tracker = new ProgressTrackerSingle()
    const timer = setInterval(() => {
      this.emit('rust-mc-progress', { id, progress: tracker.progress, total: tracker.total })
    }, 400)
    timer.unref?.()
    this.log(`Download ${asset.repo}/${asset.asset} -> ${destination}`)
    try {
      await download({
        url: this.urlsFor(asset),
        destination,
        tracker,
      })
    } finally {
      clearInterval(timer)
    }
    this.emit('rust-mc-progress', { id, progress: tracker.progress, total: tracker.total })
  }

  async installClient(id: string, options?: { force?: boolean }) {
    const def = CLIENTS.find((c) => c.id === id)
    if (!def) throw new AnyError('RustMCError', `未知的客户端：${id}`)
    const asset = def.assets[this.platformArch]
    if (!asset) throw new AnyError('RustMCError', def.fallbackReason)

    const dir = this.clientDir(id)
    await mkdir(dir, { recursive: true })
    const destination = join(dir, asset.asset)
    const exists = !options?.force && await stat(destination).then((s) => s.size > 0).catch(() => false)
    if (!exists) {
      await this.downloadAsset(id, asset, destination)
      if (!destination.endsWith('.exe')) {
        await chmod(destination, 0o755).catch(() => undefined)
      }
    }
    return this.clientView(def)
  }

  async launchClient(id: string) {
    const client = (await this.listClients()).find((c) => c.id === id)
    if (!client?.path) throw new AnyError('RustMCError', '还没下载，先点「下载」')
    const path = client.path

    // Windows 上是 NSIS 安装包，macOS 是 dmg，Linux 是可执行 AppImage
    if (this.platformKey === 'mac') {
      this.spawnDetached('open', [path])
    } else {
      this.spawnDetached(path, [])
    }
    this.log(`Launch ${id}: ${path}`)
  }

  private spawnDetached(command: string, args: string[]) {
    try {
      const child = spawn(command, args, { detached: true, stdio: 'ignore' })
      child.on('error', (e) => this.warn(`Failed to launch ${command}: ${e.message}`))
      child.unref()
    } catch (e) {
      throw new AnyError('RustMCError', `启动失败：${(e as Error).message}`)
    }
  }

  async openClientFolder(id: string) {
    const dir = this.clientDir(id)
    await mkdir(dir, { recursive: true })
    await this.app.shell.openDirectory(dir)
  }

  // ── Pumpkin 服务端 ────────────────────────────────────────────────────

  private get serverDir() {
    return join(this.root, SERVER_ID)
  }

  private get serverWorkingDir() {
    return join(this.serverDir, 'server')
  }

  private get serverAsset() {
    return SERVER_ASSETS[this.platformArch]
  }

  private get serverPath() {
    const asset = this.serverAsset
    return asset ? join(this.serverDir, asset.asset) : ''
  }

  async getServer(): Promise<RustMCServer> {
    const path = this.serverPath
    const size = path ? await stat(path).then((s) => s.size > 0).catch(() => false) : false
    const initialized = await readdir(this.serverWorkingDir).then((f) => f.length > 0).catch(() => false)
    return {
      installed: size,
      path: size ? path : undefined,
      initialized,
      state: this.serverState,
    }
  }

  async installServer(): Promise<RustMCServer> {
    const asset = this.serverAsset
    if (!asset) {
      throw new AnyError('RustMCError', 'Pumpkin 没有当前平台的构建（Windows x64/arm64、macOS Apple 芯片、Linux x64/arm64）')
    }
    await mkdir(this.serverDir, { recursive: true })
    const destination = join(this.serverDir, asset.asset)
    const exists = await stat(destination).then((s) => s.size > 0).catch(() => false)
    if (!exists) {
      await this.downloadAsset(SERVER_ID, asset, destination)
      if (!destination.endsWith('.exe')) {
        await chmod(destination, 0o755).catch(() => undefined)
      }
    }
    await mkdir(this.serverWorkingDir, { recursive: true })
    return this.getServer()
  }

  async startServer(): Promise<RustMCServerState> {
    if (this.server) return this.serverState
    const path = this.serverPath
    if (!path) throw new AnyError('RustMCError', 'Pumpkin 没有当前平台的构建')
    const exists = await stat(path).then((s) => s.size > 0).catch(() => false)
    if (!exists) throw new AnyError('RustMCError', '还没下载服务端，先点「下载服务端」')

    await mkdir(this.serverWorkingDir, { recursive: true })
    this.serverLog = []
    this.pushLines(['—— 启动 Pumpkin ——'])

    const child = spawn(path, [], {
      cwd: this.serverWorkingDir,
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...process.env },
    })
    this.server = child
    this.serverState = { running: true, pid: child.pid, startedAt: Date.now() }
    this.emit('rust-mc-server-state', this.serverState)

    child.stdout.on('data', (chunk) => this.appendLog(chunk))
    child.stderr.on('data', (chunk) => this.appendLog(chunk))
    child.on('error', (e) => {
      this.pushLines([`启动失败：${e.message}`])
      this.server = undefined
      this.serverState = { running: false }
      this.emit('rust-mc-server-state', this.serverState)
    })
    child.on('exit', (code, signal) => {
      this.pushLines([`—— 服务端已退出（code=${code ?? 'null'}${signal ? `, signal=${signal}` : ''}）——`])
      this.server = undefined
      this.serverState = { running: false }
      this.emit('rust-mc-server-state', this.serverState)
    })

    return this.serverState
  }

  /**
   * 强杀服务端进程树并断开管道。
   *
   * Windows 上 `child.kill()` 只发 TerminateProcess，孙进程会留下；更麻烦的是
   * stdout/stderr 的 pipe 句柄没释放时，Electron 主进程的事件循环不会退出，
   * 关掉启动器会卡在那里（实机验证时踩到）。
   */
  private killServer() {
    const child = this.server
    this.server = undefined
    this.serverState = { running: false }
    if (!child || !child.pid) return
    try {
      child.stdout?.destroy()
      child.stderr?.destroy()
      child.stdin?.destroy()
    } catch {
      // 管道已经关了，忽略
    }
    if (this.platformKey === 'win') {
      spawnSync('taskkill', ['/pid', String(child.pid), '/T', '/F'], { stdio: 'ignore' })
    } else {
      child.kill('SIGKILL')
    }
  }

  async stopServer(): Promise<RustMCServerState> {
    if (!this.server) return this.serverState
    this.pushLines(['—— 正在停止服务端 ——'])
    this.killServer()
    this.emit('rust-mc-server-state', this.serverState)
    return this.serverState
  }

  async getServerLog() {
    return this.serverLog
  }

  async openServerFolder() {
    await mkdir(this.serverWorkingDir, { recursive: true })
    await this.app.shell.openDirectory(this.serverWorkingDir)
  }

  private appendLog(chunk: Buffer) {
    const text = this.pendingLine + chunk.toString('utf8').replace(/\[[0-9;]*m/g, '')
    const lines = text.split(/\r?\n/)
    this.pendingLine = lines.pop() ?? ''
    if (lines.length) this.pushLines(lines)
  }

  private pushLines(lines: string[]) {
    this.serverLog.push(...lines)
    if (this.serverLog.length > LOG_LIMIT) {
      this.serverLog.splice(0, this.serverLog.length - LOG_LIMIT)
    }
    this.logBuffer.push(...lines)
    if (!this.logTimer) {
      this.logTimer = setTimeout(() => {
        this.logTimer = undefined
        const batched = this.logBuffer
        this.logBuffer = []
        if (batched.length) this.emit('rust-mc-server-log', { lines: batched })
      }, 200)
      this.logTimer.unref?.()
    }
  }
}
