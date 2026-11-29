<template>
  <v-dialog
    v-model="isShown"
    width="620"
    :persistent="!!mandatory"
    :scrim="'rgba(0, 0, 0, .55)'"
  >
    <v-card v-if="info" class="ccl-update">
      <div class="ccl-update__header">
        <div class="ccl-update__badge" :class="{ 'ccl-update__badge--mandatory': mandatory }">
          <v-icon size="22">{{ mandatory ? 'priority_high' : 'system_update' }}</v-icon>
        </div>
        <div class="flex-grow min-w-0">
          <div class="text-caption opacity-60">
            {{ mandatory ? t('cclUpdate.mandatoryTitle') : t('cclUpdate.title') }}
          </div>
          <div class="text-h6 font-weight-bold">
            {{ info.name }}
          </div>
          <div class="text-caption opacity-60 mt-1">
            {{ t('cclUpdate.currentVersion', { version }) }}
            <template v-if="info.date"> · {{ t('cclUpdate.publishedAt', { date: formatDate(info.date) }) }}</template>
          </div>
        </div>
        <v-btn v-if="!mandatory" icon="close" variant="text" size="small" @click="dismiss" />
      </div>

      <v-alert
        v-if="mandatory"
        type="warning"
        variant="tonal"
        density="compact"
        class="mx-4 mb-2"
      >
        {{ t('cclUpdate.mandatoryHint') }}
      </v-alert>

      <div class="ccl-update__notes">
        <template v-if="info.body">
          {{ info.body }}
        </template>
        <span v-else class="opacity-60">{{ t('cclUpdate.noNotes') }}</span>
      </div>

      <div v-if="downloading" class="ccl-update__progress">
        <div class="d-flex align-center justify-space-between text-caption mb-1">
          <span>{{ t('cclUpdate.downloading') }}</span>
          <span v-if="total > 0">{{ percent }}%</span>
        </div>
        <v-progress-linear
          :model-value="percent"
          :indeterminate="!total"
          height="8"
          rounded
          color="primary"
        />
        <div class="text-caption opacity-70 mt-1 d-flex justify-space-between">
          <span>
            {{ formatBytes(progress) }}<template v-if="total > 0"> / {{ formatBytes(total) }}</template>
          </span>
          <span v-if="speed > 0">
            {{ formatBytes(speed) }}/s<template v-if="eta"> · {{ t('cclUpdate.remaining', { time: eta }) }}</template>
          </span>
        </div>
      </div>

      <div v-if="error" class="px-4 pb-2 text-caption text-error">{{ error }}</div>

      <div class="ccl-update__actions">
        <v-btn variant="text" size="small" @click="openReleasePage">
          {{ t('cclUpdate.releasePage') }}
        </v-btn>
        <v-spacer />
        <template v-if="downloading">
          <v-btn variant="text" size="small" @click="cancelDownload">
            {{ t('cclUpdate.cancelDownload') }}
          </v-btn>
        </template>
        <template v-else-if="ready">
          <v-btn color="primary" variant="flat" size="small" :loading="installing" @click="install">
            {{ t('cclUpdate.installNow') }}
          </v-btn>
        </template>
        <template v-else>
          <v-btn v-if="!mandatory" variant="text" size="small" @click="dismiss">
            {{ t('cclUpdate.later') }}
          </v-btn>
          <v-btn v-if="!mandatory" variant="text" size="small" @click="skipVersion">
            {{ t('cclUpdate.skipVersion') }}
          </v-btn>
          <v-btn color="primary" variant="flat" size="small" :loading="starting" @click="startDownload">
            {{ t('cclUpdate.updateNow') }}
          </v-btn>
        </template>
      </div>
    </v-card>
  </v-dialog>
</template>

<script lang="ts" setup>
import { kEnvironment } from '@/composables/environment'
import { kSettingsState, kUpdateSettings } from '@/composables/setting'
import { useTask } from '@/composables/task'
import { injection } from '@/util/inject'
import { useLocalStorage } from '@vueuse/core'
import { computed, ref, watch } from 'vue'
import { useDialog } from '../composables/dialog'

const { isShown } = useDialog('ccl-update')
const { t } = useI18n()
const { state } = injection(kSettingsState)
const env = injection(kEnvironment)
const {
  downloadingUpdate, installing, updateInfo, updateStatus,
  downloadUpdate, quitAndInstall,
} = injection(kUpdateSettings)

const { progress, total, cancel } = useTask((task) => task.type === 'downloaUpdate')

const info = computed(() => updateInfo.value)
const mandatory = computed(() => !!info.value?.mandatory)
const updatePending = computed(() => updateStatus.value === 'pending')
const ready = computed(() => updateStatus.value === 'ready')
const downloading = computed(() => downloadingUpdate.value || (updatePending.value && total.value >= 0))

const version = computed(() => env.value?.version ?? '')
const error = ref('')
const starting = ref(false)

const speed = ref(0)
let lastBytes = 0
let lastAt = 0
watch(progress, (bytes) => {
  const now = Date.now()
  if (!lastAt) {
    lastAt = now
    lastBytes = bytes
    return
  }
  const dt = (now - lastAt) / 1000
  if (dt >= 0.5) {
    speed.value = bytes >= lastBytes ? (bytes - lastBytes) / dt : 0
    lastBytes = bytes
    lastAt = now
  }
})

const percent = computed(() => (total.value > 0 ? Math.min(100, Math.round((progress.value / total.value) * 100)) : 0))
const eta = computed(() => {
  if (!total.value || !speed.value) return ''
  const left = (total.value - progress.value) / speed.value
  if (!Number.isFinite(left) || left <= 0) return ''
  const m = Math.floor(left / 60)
  const s = Math.round(left % 60)
  return m > 0 ? `${m}m ${s}s` : `${s}s`
})

function formatBytes(n: number) {
  if (!n) return '0 B'
  if (n > 1024 * 1024 * 1024) return (n / 1024 / 1024 / 1024).toFixed(2) + ' GB'
  if (n > 1024 * 1024) return (n / 1024 / 1024).toFixed(1) + ' MB'
  if (n > 1024) return (n / 1024).toFixed(0) + ' KB'
  return n + ' B'
}

function formatDate(date: string) {
  const d = new Date(date)
  if (Number.isNaN(d.getTime())) return date
  return d.toLocaleDateString()
}

const skipped = useLocalStorage('ccl-skip-update-version', '', { writeDefaults: false })
let promptedThisSession = false

// 启动 / 检查完自动弹：强制更新忽略「跳过此版本」，普通更新跳过就不再烦
watch([info, updateStatus], ([value, status]) => {
  if (promptedThisSession || isShown.value) return
  if (!value?.newUpdate || !value.name) return
  if (status !== 'pending' && status !== 'ready') return
  if (!value.mandatory && skipped.value === value.name) return
  isShown.value = true
  promptedThisSession = true
}, { immediate: true })

function dismiss() {
  if (mandatory.value) return
  isShown.value = false
}

function skipVersion() {
  if (mandatory.value || !info.value) return
  skipped.value = info.value.name
  isShown.value = false
}

async function startDownload() {
  error.value = ''
  starting.value = true
  try {
    await downloadUpdate()
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    starting.value = false
  }
}

function cancelDownload() {
  cancel()
}

async function install() {
  error.value = ''
  try {
    await quitAndInstall()
  } catch (e) {
    error.value = (e as Error).message
  }
}

function openReleasePage() {
  window.open('https://github.com/caiwenjun-1219/CCL/releases', 'browser')
}
</script>

<style scoped>
.ccl-update__header {
  display: flex;
  align-items: flex-start;
  gap: 12px;
  padding: 20px 20px 12px;
}
.ccl-update__badge {
  width: 40px;
  height: 40px;
  border-radius: 12px;
  display: grid;
  place-items: center;
  flex: 0 0 auto;
  color: rgb(var(--v-theme-primary));
  background: rgba(var(--v-theme-primary), 0.14);
}
.ccl-update__badge--mandatory {
  color: rgb(var(--v-theme-warning));
  background: rgba(var(--v-theme-warning), 0.16);
}
.ccl-update__notes {
  max-height: 44vh;
  overflow-y: auto;
  padding: 4px 20px 12px;
  white-space: pre-wrap;
  line-height: 1.7;
  font-size: 13px;
  opacity: 0.86;
}
.ccl-update__progress {
  padding: 0 20px 8px;
}
.ccl-update__actions {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 16px 14px;
}
</style>
