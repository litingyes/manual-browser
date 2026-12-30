<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useData, withBase } from 'vitepress'

type PromoLang = 'en' | 'zh'

interface Chapter {
  seconds: number
  stamp: string
  en: string
  zh: string
}

const CHAPTERS: Chapter[] = [
  { seconds: 0, stamp: '0:00', en: 'Hook', zh: '对比开场' },
  { seconds: 5, stamp: '0:05', en: '@eN Snapshots', zh: '零注入快照' },
  { seconds: 11, stamp: '0:11', en: 'L1 Kinematics', zh: '运动学轨迹' },
  { seconds: 19, stamp: '0:19', en: 'QWERTY Typing', zh: '打字与纠错' },
  { seconds: 26, stamp: '0:26', en: 'Scroll & HMM', zh: '滚动与注意力' },
  { seconds: 33, stamp: '0:33', en: 'Clean CDP', zh: '洁净协议边界' },
  { seconds: 39, stamp: '0:39', en: 'Install', zh: '快速安装' },
]

const props = defineProps<{
  locale?: PromoLang
}>()

const { lang } = useData()

const pageLocale = computed<PromoLang>(() => {
  if (props.locale) return props.locale
  return lang.value.toLowerCase().startsWith('zh') ? 'zh' : 'en'
})

const videoLang = ref<PromoLang>(pageLocale.value)
const videoRef = ref<HTMLVideoElement | null>(null)
const containerRef = ref<HTMLElement | null>(null)

const hasStarted = ref(false)
const isPlaying = ref(false)
const currentTime = ref(0)
const isDeferred = ref(false)

let observer: IntersectionObserver | null = null

const isZhUI = computed(() => videoLang.value === 'zh')

const videoSrc = computed(() =>
  withBase(
    videoLang.value === 'zh'
      ? '/media/manual-browser-promo-zh.mp4'
      : '/media/manual-browser-promo-en.mp4',
  ),
)

const posterSrc = computed(() => withBase('/media/manual-browser-promo-poster.jpg'))

const titleText = computed(() =>
  isZhUI.value ? '45 秒实景演示：拟人操作本官网' : 'See manual-browser Drive This Site',
)

const playButtonLabel = computed(() =>
  isZhUI.value ? '播放 45 秒演示' : 'Play 45s Demo',
)

const playAriaLabel = computed(() =>
  isZhUI.value
    ? '播放 manual-browser 中文 45 秒实景演示视频'
    : 'Play manual-browser 45-second demo video',
)

const captionText = computed(() =>
  isZhUI.value
    ? '视频中所有网页画面与 @eN 标注图均由 manual-browser 实时驱动 manual-browser.vercel.app 采集生成。'
    : 'Every browser frame and @eN annotation in this demo was captured live by manual-browser driving manual-browser.vercel.app.',
)

const openLinkLabel = computed(() => (isZhUI.value ? '新标签打开 MP4 ↗' : 'Open MP4 ↗'))

const activeChapterSeconds = computed(() => {
  let active = CHAPTERS[0].seconds
  for (const ch of CHAPTERS) {
    if (currentTime.value >= ch.seconds - 0.15) {
      active = ch.seconds
    }
  }
  return active
})

function restoreDeferredMedia() {
  const el = videoRef.value
  if (!el || !isDeferred.value) return
  if (el.dataset.poster) {
    el.poster = el.dataset.poster
    delete el.dataset.poster
  }
  if (el.dataset.src) {
    el.src = el.dataset.src
    delete el.dataset.src
  }
  el.preload = 'metadata'
  isDeferred.value = false
  el.load()
}

function waitForMetadata(el: HTMLVideoElement): Promise<void> {
  if (el.readyState >= 1) return Promise.resolve()
  return new Promise((resolve) => {
    const done = () => {
      el.removeEventListener('loadedmetadata', done)
      el.removeEventListener('error', done)
      resolve()
    }
    el.addEventListener('loadedmetadata', done, { once: true })
    el.addEventListener('error', done, { once: true })
  })
}

async function startPlayback() {
  const el = videoRef.value
  if (!el) return
  restoreDeferredMedia()
  hasStarted.value = true
  try {
    await el.play()
  } catch {
    // Browser autoplay policies may defer play; native controls remain accessible.
  }
}

async function seekToChapter(seconds: number) {
  const el = videoRef.value
  if (!el) return
  restoreDeferredMedia()
  hasStarted.value = true
  if (el.readyState < 1) {
    el.load()
    await waitForMetadata(el)
  }
  el.currentTime = seconds
  currentTime.value = seconds
  try {
    await el.play()
  } catch {
    // Keep seeking accurate even if autoplay is blocked.
  }
}

async function switchVideoLang(nextLang: PromoLang) {
  if (videoLang.value === nextLang) return
  const el = videoRef.value
  const wasPlaying = isPlaying.value
  const resumeAt = hasStarted.value && el ? el.currentTime : 0

  videoLang.value = nextLang
  await nextTick()

  const updated = videoRef.value
  if (!updated) return

  if (isDeferred.value) {
    updated.dataset.src = videoSrc.value
    return
  }

  if (hasStarted.value) {
    updated.load()
    await waitForMetadata(updated)
    if (resumeAt > 0 && Number.isFinite(updated.duration)) {
      updated.currentTime = Math.min(resumeAt, Math.max(0, updated.duration - 0.1))
      currentTime.value = updated.currentTime
    }
    if (wasPlaying) {
      try {
        await updated.play()
      } catch {
        // Native controls remain ready.
      }
    }
  }
}

function onPlay() {
  hasStarted.value = true
  isPlaying.value = true
}

function onPause() {
  isPlaying.value = false
}

function onEnded() {
  isPlaying.value = false
}

function onTimeUpdate() {
  const el = videoRef.value
  if (!el) return
  currentTime.value = el.currentTime
}

watch(pageLocale, (next) => {
  if (!hasStarted.value) {
    videoLang.value = next
  }
})

onMounted(() => {
  const el = videoRef.value
  if (!el || typeof window === 'undefined') return

  const supportsLazyMedia = Object.hasOwn(HTMLMediaElement.prototype, 'loading')
  if (supportsLazyMedia || !('IntersectionObserver' in window)) return

  const rect = containerRef.value?.getBoundingClientRect()
  const alreadyNearViewport =
    rect && rect.top < window.innerHeight + 240 && rect.bottom > -240
  if (alreadyNearViewport) return

  isDeferred.value = true
  el.dataset.poster = posterSrc.value
  el.removeAttribute('poster')
  el.dataset.src = videoSrc.value
  el.removeAttribute('src')
  el.preload = 'none'

  observer = new IntersectionObserver(
    (entries) => {
      if (entries.some((entry) => entry.isIntersecting)) {
        restoreDeferredMedia()
        observer?.disconnect()
        observer = null
      }
    },
    { rootMargin: '240px 0px' },
  )

  observer.observe(containerRef.value ?? el)
})

onBeforeUnmount(() => {
  observer?.disconnect()
  observer = null
})
</script>

<template>
  <figure ref="containerRef" class="promo-showcase">
    <div class="promo-header">
      <div class="promo-heading">
        <span class="promo-dot" aria-hidden="true"></span>
        <span class="promo-title">{{ titleText }}</span>
        <span class="promo-meta">0:45 · 1080p</span>
      </div>
      <div
        class="promo-lang-switch"
        role="group"
        :aria-label="isZhUI ? '切换视频语言' : 'Switch video language'"
      >
        <button
          type="button"
          class="promo-lang-btn"
          :class="{ 'is-active': videoLang === 'en' }"
          :aria-pressed="videoLang === 'en'"
          @click="switchVideoLang('en')"
        >
          EN
        </button>
        <button
          type="button"
          class="promo-lang-btn"
          :class="{ 'is-active': videoLang === 'zh' }"
          :aria-pressed="videoLang === 'zh'"
          @click="switchVideoLang('zh')"
        >
          中文
        </button>
      </div>
    </div>

    <div class="promo-stage">
      <video
        ref="videoRef"
        class="promo-video"
        width="1920"
        height="1080"
        controls
        playsinline
        preload="metadata"
        loading="lazy"
        :poster="isDeferred ? undefined : posterSrc"
        :src="isDeferred ? undefined : videoSrc"
        @play="onPlay"
        @pause="onPause"
        @ended="onEnded"
        @timeupdate="onTimeUpdate"
      ></video>

      <button
        v-if="!hasStarted"
        type="button"
        class="promo-play-overlay"
        :aria-label="playAriaLabel"
        @click="startPlayback"
      >
        <span class="promo-play-pill">
          <svg
            class="promo-play-icon"
            viewBox="0 0 24 24"
            fill="currentColor"
            aria-hidden="true"
          >
            <path d="M8 5.5v13l10.5-6.5L8 5.5z" />
          </svg>
          <span>{{ playButtonLabel }}</span>
        </span>
      </button>
    </div>

    <nav
      class="promo-chapters"
      :aria-label="isZhUI ? '视频章节导航' : 'Video chapters'"
    >
      <button
        v-for="ch in CHAPTERS"
        :key="ch.seconds"
        type="button"
        class="promo-chapter-btn"
        :class="{ 'is-active': hasStarted && activeChapterSeconds === ch.seconds }"
        :aria-current="hasStarted && activeChapterSeconds === ch.seconds ? 'true' : undefined"
        @click="seekToChapter(ch.seconds)"
      >
        <span class="promo-chapter-stamp">{{ ch.stamp }}</span>
        <span class="promo-chapter-label">{{ isZhUI ? ch.zh : ch.en }}</span>
      </button>
    </nav>

    <figcaption class="promo-caption">
      <span class="promo-caption-text">{{ captionText }}</span>
      <a
        class="promo-open-link"
        :href="videoSrc"
        target="_blank"
        rel="noopener noreferrer"
      >
        {{ openLinkLabel }}
      </a>
    </figcaption>
  </figure>
</template>
