import {
  RustMCClient,
  RustMCClientState,
  RustMCService as IRustMCService,
  RustMCServiceKey,
  RustMCServer,
  RustMCServerState,
} from '@xmcl/runtime-api'
import { download, ProgressTrackerSingle } from '@xmcl/file-transfer'
import { AnyError } from '@xmcl/utils'
import { ChildProcess, ChildProcessWithoutNullStreams, spawn, spawnSync } from 'child_process'
import { chmod, copyFile, mkdir, readdir, rename, rm, stat } from 'fs/promises'
import { basename, dirname, join } from 'path'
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

/** 终端颜色控制符，Pumpkin 和客户端的输出里都有，控制台不需要 */
const ANSI_PATTERN = new RegExp(`${String.fromCharCode(27)}\\[[0-9;]*m`, 'g')

/**
 * 子进程输出的行缓冲：切行、清 ANSI、攒 200ms 批量推给渲染层。
 *
 * `lines` 直接当控制台的历史记录，进程退出后仍然可读。
 */
class ConsoleBuffer {
  private pending = ''
  private batch: string[] = []
  private timer?: NodeJS.Timeout

  constructor(
    readonly lines: string[],
    private readonly onLines: (lines: string[]) => void,
    private readonly limit = LOG_LIMIT,
  ) {}

  push(chunk: Buffer) {
    const text = this.pending + chunk.toString('utf8').replace(ANSI_PATTERN, '')
    const parts = text.split(/\r?\n/)
    this.pending = parts.pop() ?? ''
    if (parts.length) this.append(parts)
  }

  append(lines: string[]) {
    if (!lines.length) return
    this.lines.push(...lines)
    if (this.lines.length > this.limit) this.lines.splice(0, this.lines.length - this.limit)
    this.batch.push(...lines)
    if (this.timer) return
    this.timer = setTimeout(() => {
      this.timer = undefined
      const batched = this.batch
      this.batch = []
      if (batched.length) this.onLines(batched)
    }, 200)
    this.timer.unref?.()
  }

  /** 进程退出时把最后半行吐出来 */
  flush() {
    if (!this.pending) return
    const line = this.pending
    this.pending = ''
    this.append([line])
  }
}

interface ManagedProcess {
  def?: ClientDefinition
  child: ChildProcessWithoutNullStreams
  console: ConsoleBuffer
  state: RustMCServerState | RustMCClientState
}

@ExposeServiceKey(RustMCServiceKey)
export class RustMCService extends AbstractService implements IRustMCService {
  /** 正在运行的客户端，按 id 索引 */
  private clients = new Map<string, ManagedProcess>()
  /** 客户端最后一次退出后的状态，留给页面显示退出码 */
  private clientStates = new Map<string, RustMCClientState>()
  private clientLogs = new Map<string, string[]>()
  /** 安装后记住主程序位置，省得每次 listClients 都扫目录 */
  private executables = new Map<string, string>()

  private server?: ManagedProcess

  constructor(@Inject(LauncherAppKey) app: LauncherApp) {
    super(app)
    app.registryDisposer(() => this.killAll())
    // 关掉启动器就把客户端和服务端一起收掉，否则子进程会一直挂着、主进程也退不干净
    app.on('window-all-closed', () => this.killAll())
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

  /** 安装包缓存在 setup/ 下，跟安装出来的 app/ 分开 */
  private setupDir(id: string) {
    return join(this.clientDir(id), 'setup')
  }

  private appDir(id: string) {
    return join(this.clientDir(id), 'app')
  }

  // ── 客户端 ────────────────────────────────────────────────────────────

  private async exists(path: string) {
    return stat(path).then((s) => s.size > 0).catch(() => false)
  }

  /** 3.0.0 直接把安装包放在客户端目录下，这里兼容一下老位置 */
  private async locateSetup(id: string, asset: RemoteAsset) {
    const current = join(this.setupDir(id), asset.asset)
    if (await this.exists(current)) return current
    const legacy = join(this.clientDir(id), asset.asset)
    if (await this.exists(legacy)) return legacy
    return current
  }

  private async clientView(def: ClientDefinition): Promise<RustMCClient> {
    const running = this.clients.get(def.id)
    const state: RustMCClientState = running
      ? (running.state as RustMCClientState)
      : this.clientStates.get(def.id) ?? { running: false }

    const asset = def.assets[this.platformArch]
    if (!asset) {
      return {
        id: def.id,
        name: def.name,
        description: def.description,
        homepage: def.homepage,
        downloadable: false,
        unavailableReason: def.fallbackReason,
        downloaded: false,
        installed: false,
        state,
      }
    }

    const setup = await this.locateSetup(def.id, asset)
    const downloaded = await this.exists(setup)
    const executable = downloaded ? await this.detectExecutable(def.id) : undefined
    return {
      id: def.id,
      name: def.name,
      description: def.description,
      homepage: def.homepage,
      downloadable: true,
      downloaded,
      installed: !!executable,
      executable,
      state,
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

    await mkdir(this.setupDir(id), { recursive: true })
    const destination = join(this.setupDir(id), asset.asset)
    const legacy = join(this.clientDir(id), asset.asset)
    if (await this.exists(legacy)) {
      // 老版本下载的安装包挪到 setup/，免得重复下一遍
      await rename(legacy, destination).catch(() => undefined)
    }

    if (options?.force || !(await this.exists(destination))) {
      await this.downloadAsset(id, asset, destination)
    }

    await this.installBinary(def, asset, destination, !!options?.force)
    return this.clientView(def)
  }

  /**
   * 跑 Inno 安装器 / 卸载器。
   *
   * 直接 `spawnSync` 在纯 node 里没问题，但在 Electron 主进程里一律以退出码 1
   * 结束、连日志都不写 —— Inno 的 SetupLdr 会再拉一个自己解包出来的子进程，
   * 这一步在 Electron 的进程环境里起不来。实测用 PowerShell 的 Start-Process
   * 中转就正常，代价是多起一个 powershell.exe，安装本身只跑几秒。
   *
   * 参数里的路径要用反斜杠并自带双引号：Inno 按空白切参数，用户名带空格时
   * `/DIR=C:\Users\Jeremy Cai\...` 会被截断成 `/DIR=C:\Users\Jeremy`。
   */
  private runInstaller(exe: string, appDir: string, log?: string) {
    const win = (p: string) => p.replace(/\//g, '\\')
    const args = ['/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART']
    if (log) {
      args.push('/NOICONS', `/DIR="${win(appDir)}"`, `/LOG="${win(log)}"`)
    }
    if (this.platformKey !== 'win') {
      const result = spawnSync(exe, args, { encoding: 'utf8' })
      return { status: result.status, output: [result.stdout, result.stderr].filter(Boolean).join('\n').trim() }
    }
    const quote = (s: string) => `'${s.replace(/'/g, "''")}'`
    const script = `$ErrorActionPreference='Stop'; $p = Start-Process -FilePath ${quote(win(exe))} -ArgumentList ${args.map(quote).join(',')} -Wait -PassThru; exit $p.ExitCode`
    const result = spawnSync(
      'powershell.exe',
      ['-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command', script],
      { encoding: 'utf8', windowsHide: true },
    )
    return { status: result.status, output: [result.stdout, result.stderr].filter(Boolean).join('\n').trim() }
  }

  private async installBinary(def: ClientDefinition, asset: RemoteAsset, setup: string, force: boolean) {
    const appDir = this.appDir(def.id)
    const lower = asset.asset.toLowerCase()

    if (lower.endsWith('.exe')) {
      if (force) await this.uninstallInno(def.id)
      this.cleanInnoRecords(def.name, appDir)
      // Inno 不会自己建多级父目录，先铺好，否则初始化阶段就以退出码 1 失败
      await mkdir(appDir, { recursive: true })
      const log = join(this.clientDir(def.id), 'install.log')
      this.log(`Install ${asset.asset} -> ${appDir}`)
      const result = this.runInstaller(setup, appDir, log)
      if (result.status !== 0) {
        this.warn(`Installer exited with ${result.status}: ${result.output || '(no output)'}`)
        throw new AnyError(
          'RustMCError',
          `安装失败（退出码 ${result.status ?? 'null'}）${result.output ? `：${result.output}` : ''}，日志：${log}`,
        )
      }
    } else if (lower.endsWith('.appimage')) {
      await mkdir(appDir, { recursive: true })
      const destination = join(appDir, asset.asset)
      await copyFile(setup, destination)
      await chmod(destination, 0o755)
    } else if (lower.endsWith('.dmg')) {
      await this.installDmg(setup, appDir)
    } else {
      throw new AnyError('RustMCError', `不认识的安装包类型：${asset.asset}`)
    }

    const executable = await this.detectExecutable(def.id, true)
    if (!executable) throw new AnyError('RustMCError', '安装完成，但没在安装目录里找到主程序')
    this.log(`Installed ${def.id}: ${executable}`)
  }

  /** 重装前先跑官方卸载器，否则 Inno 会因为「已安装」拒绝写新目录 */
  private async uninstallInno(id: string) {
    const uninstaller = join(this.appDir(id), 'uninstall', 'unins000.exe')
    if (await this.exists(uninstaller)) {
      // 卸载器同样是 Inno 的 SetupLdr，Electron 里直接跑不起来，一起走中转
      this.runInstaller(uninstaller, this.appDir(id))
    }
    await rm(this.appDir(id), { recursive: true, force: true }).catch(() => undefined)
  }

  /**
   * 清掉指不到当前安装目录的 Inno 卸载记录。
   *
   * Inno 启动时先读 HKCU 的 Uninstall 键判断「已安装」：装过、后来目录被删掉
   * （换机器拷目录、手动删文件夹、上一版装在别处），安装器会以为软件还在，
   * 直接以退出码 1 结束，而且不写任何日志——排查起来非常费劲。
   */
  private cleanInnoRecords(name: string, appDir: string) {
    if (this.platformKey !== 'win') return
    const root = 'HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall'
    const list = spawnSync('reg', ['query', root], { encoding: 'utf8', windowsHide: true })
    if (list.status !== 0 || !list.stdout) return
    const normalize = (p: string) => p.replace(/[\\/]+$/, '').toLowerCase()

    for (const line of list.stdout.split(/\r?\n/)) {
      const key = line.trim()
      if (!/_is1$/i.test(key)) continue
      const display = spawnSync('reg', ['query', key, '/v', 'DisplayName'], { encoding: 'utf8', windowsHide: true })
      const displayName = /DisplayName\s+REG_SZ\s+(.*)/i.exec(display.stdout ?? '')?.[1]?.trim() ?? ''
      if (!displayName.toLowerCase().startsWith(name.toLowerCase())) continue

      const location = spawnSync('reg', ['query', key, '/v', 'InstallLocation'], { encoding: 'utf8', windowsHide: true })
      const installLocation = /InstallLocation\s+REG_SZ\s+(.*)/i.exec(location.stdout ?? '')?.[1]?.trim() ?? ''
      if (installLocation && normalize(installLocation) === normalize(appDir)) continue

      spawnSync('reg', ['delete', key, '/f'], { stdio: 'ignore', windowsHide: true })
      this.log(`Removed stale uninstall record of ${name}: ${installLocation || '(no location)'}`)
    }
  }

  private async installDmg(setup: string, appDir: string) {
    const mount = join(dirname(appDir), '.dmg')
    await rm(mount, { recursive: true, force: true }).catch(() => undefined)
    await mkdir(mount, { recursive: true })
    const attached = spawnSync('hdiutil', ['attach', setup, '-nobrowse', '-mountpoint', mount], { stdio: 'ignore' })
    if (attached.status !== 0) throw new AnyError('RustMCError', '挂载 dmg 失败')
    try {
      const bundles = (await readdir(mount)).filter((f) => f.endsWith('.app'))
      if (!bundles.length) throw new AnyError('RustMCError', 'dmg 里没有 .app')
      await rm(appDir, { recursive: true, force: true }).catch(() => undefined)
      await mkdir(appDir, { recursive: true })
      for (const bundle of bundles) {
        spawnSync('cp', ['-R', join(mount, bundle), join(appDir, bundle)], { stdio: 'ignore' })
      }
    } finally {
      spawnSync('hdiutil', ['detach', mount, '-force'], { stdio: 'ignore' })
      await rm(mount, { recursive: true, force: true }).catch(() => undefined)
    }
  }

  private async walk(dir: string, depth = 4): Promise<string[]> {
    if (depth <= 0) return []
    const entries = await readdir(dir, { withFileTypes: true }).catch(() => [])
    const files: string[] = []
    for (const entry of entries) {
      const path = join(dir, entry.name)
      if (entry.isDirectory()) files.push(...(await this.walk(path, depth - 1)))
      else if (entry.isFile()) files.push(path)
    }
    return files
  }

  /**
   * 找安装出来的主程序。
   *
   * Windows 上按体积挑最大的 exe（安装包里主程序通常最大），排除卸载器和安装包；
   * macOS 认 `.app/Contents/MacOS/*`；Linux 认 AppImage 和可执行位。
   */
  private async detectExecutable(id: string, refresh = false): Promise<string | undefined> {
    if (!refresh) {
      const cached = this.executables.get(id)
      if (cached && (await this.exists(cached))) return cached
    }
    const appDir = this.appDir(id)
    let found: string | undefined

    if (this.platformKey === 'mac') {
      const bundles = (await readdir(appDir).catch(() => [])).filter((f) => f.endsWith('.app'))
      for (const bundle of bundles) {
        const macos = join(appDir, bundle, 'Contents', 'MacOS')
        const bin = (await readdir(macos).catch(() => [])).find((f) => !f.endsWith('.dylib'))
        if (bin) {
          found = join(macos, bin)
          break
        }
      }
    } else if (this.platformKey === 'linux') {
      const candidates = (await this.walk(appDir)).filter((f) => f.endsWith('.AppImage'))
      found = candidates[0]
      if (!found) {
        for (const file of await this.walk(appDir)) {
          const mode = await stat(file).then((s) => s.mode).catch(() => 0)
          if (mode & 0o111) {
            found = file
            break
          }
        }
      }
    } else {
      const files = (await this.walk(appDir)).filter((f) => f.toLowerCase().endsWith('.exe'))
      const usable = files.filter((f) => !/unins/i.test(basename(f)) && !/setup|installer/i.test(basename(f)))
      const sized = await Promise.all(
        usable.map(async (f) => ({ f, size: await stat(f).then((s) => s.size).catch(() => 0) })),
      )
      sized.sort((a, b) => b.size - a.size)
      found = sized[0]?.f
    }

    if (found) this.executables.set(id, found)
    return found
  }

  private clientLogsOf(id: string) {
    let lines = this.clientLogs.get(id)
    if (!lines) {
      lines = []
      this.clientLogs.set(id, lines)
    }
    return lines
  }

  async startClient(id: string): Promise<RustMCClientState> {
    const running = this.clients.get(id)
    if (running) return running.state as RustMCClientState

    const def = CLIENTS.find((c) => c.id === id)
    if (!def) throw new AnyError('RustMCError', `未知的客户端：${id}`)
    const view = await this.clientView(def)
    if (!view.executable) {
      throw new AnyError('RustMCError', view.downloaded ? '安装不完整，先点「重新安装」' : '还没下载，先点「下载并安装」')
    }

    const lines = this.clientLogsOf(id)
    lines.length = 0
    const console = new ConsoleBuffer(lines, (batch) => this.emit('rust-mc-client-log', { id, lines: batch }))
    console.append([`—— 启动 ${def.name} ——`, view.executable])

    const child = spawn(view.executable, [], {
      cwd: dirname(view.executable),
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...process.env },
    })
    const state: RustMCClientState = { running: true, pid: child.pid, startedAt: Date.now() }
    this.clients.set(id, { def, child, console, state })
    this.emit('rust-mc-client-state', { id, state })

    child.stdout.on('data', (chunk) => console.push(chunk))
    child.stderr.on('data', (chunk) => console.push(chunk))
    child.on('error', (e) => {
      console.append([`启动失败：${e.message}`])
      this.finishClient(id, child, null)
    })
    child.on('exit', (code, signal) => {
      console.flush()
      console.append([`—— ${def.name} 已退出（code=${code ?? 'null'}${signal ? `, signal=${signal}` : ''}）——`])
      this.finishClient(id, child, signal ? null : code)
    })

    return state
  }

  private finishClient(id: string, child: ChildProcess, exitCode: number | null) {
    const record = this.clients.get(id)
    // stopClient 可能先一步收掉了记录，这里就不要再发一次状态
    if (!record || record.child !== child) return
    this.clients.delete(id)
    const state: RustMCClientState = { running: false, startedAt: record.state.startedAt, exitCode }
    this.clientStates.set(id, state)
    this.emit('rust-mc-client-state', { id, state })
  }

  async stopClient(id: string): Promise<RustMCClientState> {
    const record = this.clients.get(id)
    if (!record) return this.clientStates.get(id) ?? { running: false }
    record.console.append(['—— 正在停止客户端 ——'])
    this.killTree(record.child)
    const state: RustMCClientState = { running: false, startedAt: record.state.startedAt, exitCode: null }
    this.clientStates.set(id, state)
    this.clients.delete(id)
    this.emit('rust-mc-client-state', { id, state })
    return state
  }

  async getClientLog(id: string) {
    return this.clientLogsOf(id).slice()
  }

  async openClientFolder(id: string) {
    const dir = (await this.exists(this.appDir(id))) ? this.appDir(id) : this.clientDir(id)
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

  private get serverState(): RustMCServerState {
    return (this.server?.state as RustMCServerState) ?? { running: false }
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
    const lines: string[] = []
    const console = new ConsoleBuffer(lines, (batch) => this.emit('rust-mc-server-log', { lines: batch }))
    console.append(['—— 启动 Pumpkin ——'])

    const child = spawn(path, [], {
      cwd: this.serverWorkingDir,
      stdio: ['pipe', 'pipe', 'pipe'],
      env: { ...process.env },
    })
    const state: RustMCServerState = { running: true, pid: child.pid, startedAt: Date.now() }
    this.server = { child, console, state }
    this.emit('rust-mc-server-state', state)

    child.stdout.on('data', (chunk) => console.push(chunk))
    child.stderr.on('data', (chunk) => console.push(chunk))
    child.on('error', (e) => {
      console.append([`启动失败：${e.message}`])
      this.finishServer(child)
    })
    child.on('exit', (code, signal) => {
      console.flush()
      console.append([`—— 服务端已退出（code=${code ?? 'null'}${signal ? `, signal=${signal}` : ''}）——`])
      this.finishServer(child)
    })

    return state
  }

  private finishServer(child: ChildProcess) {
    const record = this.server
    if (!record || record.child !== child) return
    this.server = undefined
    this.emit('rust-mc-server-state', { running: false })
  }

  /**
   * 强杀进程树并断开管道。
   *
   * Windows 上 `child.kill()` 只发 TerminateProcess，孙进程会留下；更麻烦的是
   * stdout/stderr 的 pipe 句柄没释放时，Electron 主进程的事件循环不会退出，
   * 关掉启动器会卡在那里（实机验证时踩到）。
   */
  private killTree(child: ChildProcess) {
    if (!child.pid) return
    try {
      child.stdout?.destroy()
      child.stderr?.destroy()
      child.stdin?.destroy()
    } catch {
      // 管道已经关了，忽略
    }
    if (this.platformKey === 'win') {
      spawnSync('taskkill', ['/pid', String(child.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true })
    } else {
      child.kill('SIGKILL')
    }
  }

  async stopServer(): Promise<RustMCServerState> {
    const record = this.server
    if (!record) return this.serverState
    record.console.append(['—— 正在停止服务端 ——'])
    this.killTree(record.child)
    this.server = undefined
    const state: RustMCServerState = { running: false }
    this.emit('rust-mc-server-state', state)
    return state
  }

  async getServerLog() {
    return this.server?.console.lines.slice() ?? []
  }

  async openServerFolder() {
    await mkdir(this.serverWorkingDir, { recursive: true })
    await this.app.shell.openDirectory(this.serverWorkingDir)
  }

  private killAll() {
    for (const [id, record] of this.clients) {
      record.console.append(['—— 启动器退出，停止客户端 ——'])
      this.killTree(record.child)
      this.clients.delete(id)
    }
    if (this.server) {
      this.killTree(this.server.child)
      this.server = undefined
    }
  }
}
