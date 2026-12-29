<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useData, withBase } from 'vitepress'
import { data as diagramDimensions } from '../data/diagrams.data'

type LoadState = 'idle' | 'loading' | 'loaded' | 'error'

const props = defineProps<{
  name: string
  alt: string
  caption?: string
  locale?: 'en' | 'zh'
  eager?: boolean
}>()

const { lang, isDark } = useData()

const resolvedLocale = computed<'en' | 'zh'>(() => {
  if (props.locale) return props.locale
  return lang.value.toLowerCase().startsWith('zh') ? 'zh' : 'en'
})

const isZh = computed(() => resolvedLocale.value === 'zh')

const dims = computed(
  () => diagramDimensions[`${resolvedLocale.value}/${props.name}`] ?? { width: 1200, height: 675 },
)

const retryNonce = ref(0)

const lightSrc = computed(() => {
  const base = withBase(`/diagrams/${resolvedLocale.value}/${props.name}-light.svg`)
  return retryNonce.value > 0 ? `${base}?r=${retryNonce.value}` : base
})

const darkSrc = computed(() => {
  const base = withBase(`/diagrams/${resolvedLocale.value}/${props.name}-dark.svg`)
  return retryNonce.value > 0 ? `${base}?r=${retryNonce.value}` : base
})

const interactiveHref = computed(() =>
  withBase(`/diagrams/${resolvedLocale.value}/${props.name}.html`),
)

const openLabel = computed(() =>
  isZh.value ? '打开交互视图 ↗' : 'Open interactive diagram ↗',
)

const loadingText = computed(() => (isZh.value ? '正在加载示意图…' : 'Loading diagram…'))
const errorText = computed(() => (isZh.value ? '示意图加载失败。' : 'Failed to load diagram.'))
const retryLabel = computed(() => (isZh.value ? '重试' : 'Retry'))

const lightLoading = computed(() => (props.eager && !isDark.value ? undefined : 'lazy'))
const lightFetchPriority = computed(() =>
  props.eager ? (!isDark.value ? 'high' : 'low') : undefined,
)
const darkLoading = computed(() => (props.eager && isDark.value ? undefined : 'lazy'))
const darkFetchPriority = computed(() =>
  props.eager ? (isDark.value ? 'high' : 'low') : undefined,
)

const lightImgRef = ref<HTMLImageElement | null>(null)
const darkImgRef = ref<HTMLImageElement | null>(null)

const isHydrated = ref(false)
const lightState = ref<LoadState>('idle')
const darkState = ref<LoadState>('idle')

const statusMessage = ref('')
let lastAnnouncement = ''
let statusTimer: ReturnType<typeof setTimeout> | null = null

const activeState = computed<LoadState>(() => (isDark.value ? darkState.value : lightState.value))
const isBusy = computed(() => isHydrated.value && activeState.value === 'loading')
const hasError = computed(() => isHydrated.value && activeState.value === 'error')

function stateRefFor(theme: 'light' | 'dark') {
  return theme === 'dark' ? darkState : lightState
}

function imgRefFor(theme: 'light' | 'dark') {
  return theme === 'dark' ? darkImgRef : lightImgRef
}

function syncImageState(el: HTMLImageElement | null, stateRef: typeof lightState) {
  if (el && el.complete && el.naturalWidth > 0) {
    stateRef.value = 'loaded'
  } else if (stateRef.value !== 'error') {
    stateRef.value = 'loading'
  }
}

function syncActiveImage() {
  const theme = isDark.value ? 'dark' : 'light'
  syncImageState(imgRefFor(theme).value, stateRefFor(theme))
}

function onImgLoad(theme: 'light' | 'dark') {
  const el = imgRefFor(theme).value
  const stateRef = stateRefFor(theme)
  const expectedSrc = theme === 'dark' ? darkSrc.value : lightSrc.value
  const capturedUrl = el?.currentSrc || el?.src || ''

  if (!el || typeof el.decode !== 'function') {
    stateRef.value = 'loaded'
    return
  }

  el.decode()
    .catch(() => {})
    .finally(() => {
      const currentUrl = el.currentSrc || el.src || ''
      const stillMatches =
        (capturedUrl && currentUrl === capturedUrl) || el.getAttribute('src') === expectedSrc
      if (stillMatches) {
        stateRef.value = 'loaded'
      }
    })
}

function onImgError(theme: 'light' | 'dark') {
  stateRefFor(theme).value = 'error'
}

function retryLoad() {
  const theme = isDark.value ? 'dark' : 'light'
  stateRefFor(theme).value = 'loading'
  retryNonce.value += 1
}

function clearStatusTimer() {
  if (statusTimer !== null) {
    clearTimeout(statusTimer)
    statusTimer = null
  }
}

watch(isBusy, (busy) => {
  clearStatusTimer()
  if (busy) {
    statusTimer = setTimeout(() => {
      let msg = loadingText.value
      if (msg === lastAnnouncement) {
        msg += '\u00A0'
      }
      lastAnnouncement = msg
      statusMessage.value = msg
    }, 150)
  } else {
    statusMessage.value = ''
  }
})

watch([resolvedLocale, () => props.name], () => {
  lightState.value = 'idle'
  darkState.value = 'idle'
  if (isHydrated.value) {
    nextTick(() => syncActiveImage())
  }
})

watch(isDark, () => {
  if (isHydrated.value) {
    nextTick(() => syncActiveImage())
  }
})

onMounted(() => {
  isHydrated.value = true
  syncActiveImage()
})

onBeforeUnmount(() => {
  clearStatusTimer()
  statusMessage.value = ''
})
</script>

<template>
  <figure class="archify-diagram">
    <div class="archify-diagram-header">
      <span class="archify-diagram-title">{{ alt }}</span>
      <a
        class="archify-diagram-link"
        :href="interactiveHref"
        target="_blank"
        rel="noopener noreferrer"
      >
        {{ openLabel }}
      </a>
    </div>
    <p class="archify-sr-only" role="status">{{ statusMessage }}</p>
    <div
      class="archify-diagram-stage"
      :style="{ '--archify-aspect': `${dims.width} / ${dims.height}` }"
      :aria-busy="isBusy ? 'true' : undefined"
      :aria-hidden="isBusy ? 'true' : undefined"
      :inert="isBusy || undefined"
    >
      <img
        ref="lightImgRef"
        class="archify-img archify-img-light"
        :src="lightSrc"
        :alt="alt"
        :width="dims.width"
        :height="dims.height"
        :loading="lightLoading"
        :fetchpriority="lightFetchPriority"
        decoding="async"
        @load="onImgLoad('light')"
        @error="onImgError('light')"
      />
      <img
        ref="darkImgRef"
        class="archify-img archify-img-dark"
        :src="darkSrc"
        :alt="alt"
        :width="dims.width"
        :height="dims.height"
        :loading="darkLoading"
        :fetchpriority="darkFetchPriority"
        decoding="async"
        @load="onImgLoad('dark')"
        @error="onImgError('dark')"
      />
      <div v-if="hasError" class="archify-diagram-error">
        <p class="archify-diagram-error-text">{{ errorText }}</p>
        <div class="archify-diagram-error-actions">
          <button type="button" class="archify-retry-btn" @click="retryLoad">
            {{ retryLabel }}
          </button>
          <a
            class="archify-diagram-link"
            :href="interactiveHref"
            target="_blank"
            rel="noopener noreferrer"
          >
            {{ openLabel }}
          </a>
        </div>
      </div>
    </div>
    <figcaption v-if="caption" class="archify-diagram-caption">
      {{ caption }}
    </figcaption>
  </figure>
</template>
