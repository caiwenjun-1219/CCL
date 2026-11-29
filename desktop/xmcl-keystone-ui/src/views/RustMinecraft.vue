<template>
  <div class="rustmc">
    <div class="rustmc__header">
      <div>
        <h1 class="text-h5 font-weight-bold">{{ t('rustmc.name') }}</h1>
        <p class="text-body-2 opacity-70 mt-1 mb-0">{{ t('rustmc.description') }}</p>
      </div>
      <v-btn variant="text" :loading="loading" @click="refresh">
        <v-icon start>refresh</v-icon>
        {{ t('rustmc.refresh') }}
      </v-btn>
    </div>

    <v-alert v-if="error" type="error" variant="tonal" class="mb-4" closable @click:close="error = ''">
      {{ error }}
    </v-alert>

    <h2 class="text-subtitle-1 font-weight-bold mb-3">{{ t('rustmc.clients') }}</h2>
    <div class="rustmc__grid">
      <v-card
        v-for="client in clients"
        :key="client.id"
        :data-testid="`rustmc-client-${client.id}`"
        variant="tonal"
        class="rustmc__card"
      >
        <v-card-item>
          <v-card-title class="d-flex align-center gap-2">
            {{ client.name }}
            <v-chip v-if="client.installed" size="x-small" color="success" label>
              {{ t('rustmc.downloaded') }}
            </v-chip>
          </v-card-title>
          <v-card-subtitle class="mt-1" style="white-space: normal">
            {{ client.description }}
          </v-card-subtitle>
        </v-card-item>

        <v-card-text class="pb-0">
          <div v-if="!client.downloadable" class="text-caption opacity-70">
            {{ client.unavailableReason }}
          </div>
          <div v-else-if="progress[client.id]" class="mt-1">
            <v-progress-linear
              :model-value="percentOf(progress[client.id])"
              :indeterminate="!progress[client.id].total"
              height="6"
              rounded
            />
            <div class="text-caption opacity-70 mt-1">
              {{ formatBytes(progress[client.id].progress) }}
              <template v-if="progress[client.id].total">
                / {{ formatBytes(progress[client.id].total) }} · {{ percentOf(progress[client.id]) }}%
              </template>
            </div>
          </div>
        </v-card-text>

        <v-card-actions class="flex-wrap">
          <v-btn
            v-if="client.downloadable && !client.installed"
            color="primary"
            variant="flat"
            size="small"
            :loading="busy[client.id]"
            data-testid="rustmc-client-install"
            @click="install(client.id)"
          >
            {{ t('rustmc.download') }}
          </v-btn>
          <template v-else-if="client.downloadable">
            <v-btn color="primary" variant="flat" size="small" data-testid="rustmc-client-launch" @click="launch(client.id)">
              {{ t(platform === 'mac' ? 'rustmc.openImage' : platform === 'win' ? 'rustmc.runInstaller' : 'rustmc.runClient') }}
            </v-btn>
            <v-btn variant="text" size="small" :loading="busy[client.id]" data-testid="rustmc-client-redownload" @click="install(client.id, true)">
              {{ t('rustmc.redownload') }}
            </v-btn>
          </template>
          <v-btn variant="text" size="small" @click="openClientFolder(client.id)">
            {{ t('rustmc.openFolder') }}
          </v-btn>
          <v-btn variant="text" size="small" @click="openUrl(client.homepage)">
            {{ t('rustmc.homepage') }}
          </v-btn>
        </v-card-actions>
      </v-card>
    </div>

    <h2 class="text-subtitle-1 font-weight-bold mt-8 mb-3">{{ t('rustmc.server') }}</h2>
    <v-card variant="tonal" class="rustmc__card" data-testid="rustmc-server">
      <v-card-item>
        <v-card-title class="d-flex align-center gap-2">
          Pumpkin
          <v-chip
            size="x-small"
            :color="server?.state.running ? 'success' : server?.installed ? 'warning' : ''"
            label
          >
            {{ server?.state.running ? t('rustmc.serverRunning') : server?.installed ? t('rustmc.serverStopped') : t('rustmc.notDownloaded') }}
          </v-chip>
        </v-card-title>
        <v-card-subtitle class="mt-1" style="white-space: normal">
          {{ t('rustmc.serverDescription') }}
        </v-card-subtitle>
      </v-card-item>

      <v-card-text class="pb-2">
        <div v-if="progress.pumpkin" class="mt-1">
          <v-progress-linear
            :model-value="percentOf(progress.pumpkin)"
            :indeterminate="!progress.pumpkin.total"
            height="6"
            rounded
          />
          <div class="text-caption opacity-70 mt-1">
            {{ formatBytes(progress.pumpkin.progress) }}
            <template v-if="progress.pumpkin.total">
              / {{ formatBytes(progress.pumpkin.total) }} · {{ percentOf(progress.pumpkin) }}%
            </template>
          </div>
        </div>
        <div v-else-if="server && !server.installed" class="text-caption opacity-70">
          {{ t('rustmc.serverHint') }}
        </div>
      </v-card-text>

      <v-card-actions class="flex-wrap">
        <v-btn
          v-if="!server?.installed"
          color="primary"
          variant="flat"
          size="small"
          :loading="busy.pumpkin"
          data-testid="rustmc-server-install"
          @click="installServer"
        >
          {{ t('rustmc.downloadServer') }}
        </v-btn>
        <v-btn
          v-else-if="!server?.state.running"
          color="primary"
          variant="flat"
          size="small"
          :loading="busy.pumpkin"
          data-testid="rustmc-server-start"
          @click="startServer"
        >
          {{ t('rustmc.startServer') }}
        </v-btn>
        <v-btn
          v-else
          color="error"
          variant="flat"
          size="small"
          :loading="busy.pumpkin"
          data-testid="rustmc-server-stop"
          @click="stopServer"
        >
          {{ t('rustmc.stopServer') }}
        </v-btn>
        <v-btn variant="text" size="small" @click="openServerFolder">
          {{ t('rustmc.openServerFolder') }}
        </v-btn>
        <v-btn variant="text" size="small" @click="clearLogs">
          {{ t('rustmc.clearLog') }}
        </v-btn>
        <v-btn variant="text" size="small" @click="openUrl('https://pumpkinmc.org/')">
          {{ t('rustmc.homepage') }}
        </v-btn>
      </v-card-actions>

      <v-card-text>
        <div ref="consoleEl" class="rustmc__console" data-testid="rustmc-server-console">
          <div v-if="!logs.length" class="opacity-50">{{ t('rustmc.consoleEmpty') }}</div>
          <div v-for="(line, i) in logs" :key="i">{{ line }}</div>
        </div>
      </v-card-text>
    </v-card>
  </div>
</template>

<script lang="ts" setup>
import { useService } from '@/composables'
import { RustMCClient, RustMCProgress, RustMCServer, RustMCServiceKey } from '@xmcl/runtime-api'
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'

const { t } = useI18n()
const service = useService(RustMCServiceKey)

const clients = ref<RustMCClient[]>([])
const server = ref<RustMCServer>()
const logs = ref<string[]>([])
const progress = ref<Record<string, RustMCProgress>>({})
const busy = ref<Record<string, boolean>>({})
const loading = ref(false)
const error = ref('')
const consoleEl = ref<HTMLElement>()

const platform = computed(() => (navigator.userAgent.includes('Mac') ? 'mac' : navigator.userAgent.includes('Linux') ? 'linux' : 'win'))

function formatBytes(n: number) {
  if (!n) return '0 B'
  if (n > 1024 * 1024 * 1024) return (n / 1024 / 1024 / 1024).toFixed(2) + ' GB'
  if (n > 1024 * 1024) return (n / 1024 / 1024).toFixed(1) + ' MB'
  if (n > 1024) return (n / 1024).toFixed(0) + ' KB'
  return n + ' B'
}

function percentOf(p: RustMCProgress) {
  return p.total ? Math.min(100, Math.round((p.progress / p.total) * 100)) : 0
}

async function refresh() {
  loading.value = true
  try {
    clients.value = await service.listClients()
    server.value = await service.getServer()
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    loading.value = false
  }
}

async function withBusy(id: string, task: () => Promise<unknown>) {
  busy.value = { ...busy.value, [id]: true }
  error.value = ''
  try {
    await task()
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    busy.value = { ...busy.value, [id]: false }
    const { [id]: _drop, ...rest } = progress.value
    progress.value = rest
  }
}

const install = (id: string, force = false) => withBusy(id, async () => {
  await service.installClient(id, { force })
  await refresh()
})

const launch = (id: string) => withBusy(id, () => service.launchClient(id))
const openClientFolder = (id: string) => service.openClientFolder(id).catch((e) => { error.value = (e as Error).message })
const openServerFolder = () => service.openServerFolder().catch((e) => { error.value = (e as Error).message })
const openUrl = (url: string) => window.open(url, 'browser')

const installServer = () => withBusy('pumpkin', async () => {
  await service.installServer()
  await refresh()
})

const startServer = () => withBusy('pumpkin', async () => {
  server.value = { ...(server.value ?? { installed: true, initialized: false }), state: await service.startServer() }
})

const stopServer = () => withBusy('pumpkin', async () => {
  if (server.value) server.value = { ...server.value, state: await service.stopServer() }
})

function clearLogs() {
  logs.value = []
}

function onProgress(p: RustMCProgress) {
  progress.value = { ...progress.value, [p.id]: p }
}

function onServerLog(payload: { lines: string[] }) {
  logs.value = [...logs.value, ...payload.lines].slice(-500)
}

function onServerState(state: RustMCServer['state']) {
  if (server.value) server.value = { ...server.value, state }
  else server.value = { installed: true, initialized: true, state }
}

watch(() => logs.value.length, async () => {
  await nextTick()
  if (consoleEl.value) consoleEl.value.scrollTop = consoleEl.value.scrollHeight
})

onMounted(async () => {
  service.on('rust-mc-progress', onProgress)
  service.on('rust-mc-server-log', onServerLog)
  service.on('rust-mc-server-state', onServerState)
  logs.value = await service.getServerLog().catch(() => [])
  await refresh()
})

onUnmounted(() => {
  service.removeListener('rust-mc-progress', onProgress)
  service.removeListener('rust-mc-server-log', onServerLog)
  service.removeListener('rust-mc-server-state', onServerState)
})
</script>

<style scoped>
.rustmc {
  padding: 24px 28px 40px;
  max-width: 1080px;
  margin: 0 auto;
}
.rustmc__header {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 16px;
  margin-bottom: 16px;
}
.rustmc__grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(300px, 1fr));
  gap: 16px;
}
.rustmc__card {
  display: flex;
  flex-direction: column;
}
.rustmc__console {
  height: 220px;
  overflow-y: auto;
  padding: 10px 12px;
  border-radius: 8px;
  background: rgba(0, 0, 0, 0.35);
  font-family: ui-monospace, Consolas, monospace;
  font-size: 12px;
  line-height: 1.5;
  white-space: pre-wrap;
  word-break: break-all;
}
</style>
