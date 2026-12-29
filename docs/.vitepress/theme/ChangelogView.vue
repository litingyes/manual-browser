<script setup lang="ts">
import { computed, onBeforeUnmount, reactive, ref } from 'vue'
import { useData } from 'vitepress'
import {
  data as changelogData,
  type ChangeSection,
  type ReleaseEntry,
  type SectionKind,
} from '../data/changelog.data'

const props = defineProps<{
  locale?: 'en' | 'zh'
}>()

const { lang } = useData()

const resolvedLocale = computed<'en' | 'zh'>(() => {
  if (props.locale) return props.locale
  return lang.value.toLowerCase().startsWith('zh') ? 'zh' : 'en'
})

const isZh = computed(() => resolvedLocale.value === 'zh')

const ALL_KINDS: SectionKind[] = ['breaking', 'feat', 'fix', 'docs', 'chore', 'other']
const SECONDARY_KINDS = new Set<SectionKind>(['chore', 'other'])

const copyStrings = computed(() =>
  isZh.value
    ? {
        title: '更新日志',
        subtitle: '记录 manual-browser 每个正式版本的功能演进、问题修复与维护变更。',
        releasesLink: 'GitHub Releases',
        rawLink: 'CHANGELOG.zh-CN.md',
        rawHref: 'https://github.com/litingyes/manual-browser/blob/release/CHANGELOG.zh-CN.md',
        latest: '最新',
        installLabel: '安装最新版本',
        copyInstall: '复制安装命令',
        copyLink: (ver: string) => `复制 ${ver} 锚点链接`,
        copied: '已复制',
        copyFailed: '复制失败',
        searchLabel: '搜索变更记录',
        searchPlaceholder: '搜索功能、修复、模块或 commit...',
        clearSearch: '清除搜索',
        filterGroupLabel: '按变更类型筛选',
        all: '全部',
        kinds: {
          breaking: '破坏性变更',
          feat: '新功能',
          fix: '问题修复',
          docs: '文档更新',
          chore: '维护与 CI',
          other: '其他变更',
        } as Record<SectionKind, string>,
        densityLabel: (kind: SectionKind, count: number) => {
          const map: Record<SectionKind, string> = {
            breaking: `${count} 破坏性`,
            feat: `${count} 功能`,
            fix: `${count} 修复`,
            docs: `${count} 文档`,
            chore: `${count} 维护`,
            other: `${count} 其他`,
          }
          return map[kind]
        },
        jumpTo: '版本跳转',
        expandMaint: '展开维护变更',
        collapseMaint: '收起维护变更',
        clearScope: (scope: string) => `清除模块筛选 ${scope}`,
        scopeBadgeLabel: (scope: string, active: boolean) =>
          active ? `取消筛选模块 ${scope}` : `仅查看模块 ${scope}`,
        resetFilters: '重置筛选',
        matchedStatus: (shown: number, total: number, scope: string | null, query: string) => {
          const parts = [`显示 ${shown} / ${total} 条变更`]
          if (scope) parts.push(`模块：${scope}`)
          if (query) parts.push(`关键词：“${query}”`)
          return parts.join(' · ')
        },
        releasePage: 'GitHub Release',
        compareLabel: '变更对比',
        commitsLabel: '提交记录',
        emptyTitle: '没有找到匹配的变更记录',
        emptyBody: (query: string, category: string | null, scope: string | null) => {
          const filters: string[] = []
          if (category) filters.push(`类型「${category}」`)
          if (scope) filters.push(`模块「${scope}」`)
          if (query) filters.push(`关键词「${query}」`)
          return `当前筛选条件（${filters.join('、')}）下没有匹配项。`
        },
        clearAll: '清除全部筛选',
      }
    : {
        title: 'Changelog',
        subtitle: 'Release history, fixes, and maintenance updates for manual-browser.',
        releasesLink: 'GitHub Releases',
        rawLink: 'CHANGELOG.md',
        rawHref: 'https://github.com/litingyes/manual-browser/blob/release/CHANGELOG.md',
        latest: 'Latest',
        installLabel: 'Install latest',
        copyInstall: 'Copy install command',
        copyLink: (ver: string) => `Copy link to ${ver}`,
        copied: 'Copied',
        copyFailed: 'Copy failed',
        searchLabel: 'Search changelog entries',
        searchPlaceholder: 'Search features, fixes, scopes, or commits...',
        clearSearch: 'Clear search',
        filterGroupLabel: 'Filter changes by category',
        all: 'All',
        kinds: {
          breaking: 'Breaking Changes',
          feat: 'Features',
          fix: 'Bug Fixes',
          docs: 'Documentation',
          chore: 'Maintenance & CI',
          other: 'Other Changes',
        } as Record<SectionKind, string>,
        densityLabel: (kind: SectionKind, count: number) => {
          const map: Record<SectionKind, string> = {
            breaking: `${count} breaking`,
            feat: count === 1 ? '1 feature' : `${count} features`,
            fix: count === 1 ? '1 fix' : `${count} fixes`,
            docs: `${count} docs`,
            chore: `${count} maint`,
            other: `${count} other`,
          }
          return map[kind]
        },
        jumpTo: 'Jump to',
        expandMaint: 'Expand maintenance',
        collapseMaint: 'Collapse maintenance',
        clearScope: (scope: string) => `Clear scope filter ${scope}`,
        scopeBadgeLabel: (scope: string, active: boolean) =>
          active ? `Clear filter for ${scope} scope` : `Filter by ${scope} scope`,
        resetFilters: 'Reset',
        matchedStatus: (shown: number, total: number, scope: string | null, query: string) => {
          const parts = [`Showing ${shown} of ${total} changes`]
          if (scope) parts.push(`scope: ${scope}`)
          if (query) parts.push(`query: "${query}"`)
          return parts.join(' · ')
        },
        releasePage: 'GitHub Release',
        compareLabel: 'Compare changes',
        commitsLabel: 'View commits',
        emptyTitle: 'No matching changes found',
        emptyBody: (query: string, category: string | null, scope: string | null) => {
          const filters: string[] = []
          if (category) filters.push(`category "${category}"`)
          if (scope) filters.push(`scope "${scope}"`)
          if (query) filters.push(`search "${query}"`)
          return `No entries match the active filters (${filters.join(', ')}).`
        },
        clearAll: 'Clear all filters',
      },
)

const releases = computed<ReleaseEntry[]>(() => changelogData[resolvedLocale.value].releases)
const latestRelease = computed<ReleaseEntry | null>(() => releases.value[0] ?? null)
const latestInstallCmd = computed(() =>
  latestRelease.value ? `npm i -g manual-browser@${latestRelease.value.semver}` : '',
)

const searchInputId = computed(() => `cl-search-${resolvedLocale.value}`)
const searchQuery = ref('')
const activeCategory = ref<SectionKind | 'all'>('all')
const activeScope = ref<string | null>(null)
const maintenanceExpanded = ref(false)
const manualDetailsState = reactive<Record<string, boolean>>({})

const categoryTotals = computed(() => {
  const totals: Record<SectionKind, number> = {
    breaking: 0,
    feat: 0,
    fix: 0,
    docs: 0,
    chore: 0,
    other: 0,
  }
  for (const rel of releases.value) {
    for (const kind of ALL_KINDS) {
      totals[kind] += rel.counts[kind]
    }
  }
  return totals
})

const presentKinds = computed<SectionKind[]>(() =>
  ALL_KINDS.filter((kind) => categoryTotals.value[kind] > 0),
)

const totalChangeCount = computed(() =>
  releases.value.reduce((sum, rel) => sum + rel.totalChanges, 0),
)

const hasFilters = computed(
  () =>
    activeCategory.value !== 'all' ||
    activeScope.value !== null ||
    searchQuery.value.trim().length > 0,
)

const forceOpenSecondary = computed(
  () =>
    maintenanceExpanded.value ||
    activeCategory.value === 'chore' ||
    activeCategory.value === 'other' ||
    activeScope.value !== null ||
    searchQuery.value.trim().length > 0,
)

function hasCollapsibleSecondary(rel: ReleaseEntry): boolean {
  const hasPrimary = rel.sections.some((sec) => !SECONDARY_KINDS.has(sec.kind))
  const hasSecondary = rel.sections.some((sec) => SECONDARY_KINDS.has(sec.kind))
  return hasPrimary && hasSecondary
}

const showMaintenanceToggle = computed(() =>
  filteredReleases.value.some((view) => view.hasCollapsible),
)

function matchesQuery(
  release: ReleaseEntry,
  section: ChangeSection,
  scope: string | null,
  rawText: string,
  commitShort: string | null,
  queryLower: string,
): boolean {
  if (!queryLower) return true
  const haystack = [
    release.version,
    release.date,
    section.title,
    scope ?? '',
    rawText,
    commitShort ?? '',
  ]
    .join(' ')
    .toLowerCase()
  return haystack.includes(queryLower)
}

interface FilteredReleaseView {
  release: ReleaseEntry
  isLatest: boolean
  primarySections: ChangeSection[]
  secondarySections: ChangeSection[]
  hasCollapsible: boolean
  visibleCount: number
}

const filteredReleases = computed<FilteredReleaseView[]>(() => {
  const queryLower = searchQuery.value.trim().toLowerCase()
  const list: FilteredReleaseView[] = []

  releases.value.forEach((release, index) => {
    const matchedSections: ChangeSection[] = []
    let visibleCount = 0

    for (const section of release.sections) {
      if (activeCategory.value !== 'all' && section.kind !== activeCategory.value) {
        continue
      }
      const items = section.items.filter((item) => {
        if (activeScope.value !== null && item.scope !== activeScope.value) {
          return false
        }
        return matchesQuery(
          release,
          section,
          item.scope,
          item.rawText,
          item.commit?.short ?? null,
          queryLower,
        )
      })
      if (items.length > 0) {
        matchedSections.push({
          ...section,
          items,
        })
        visibleCount += items.length
      }
    }

    if (matchedSections.length > 0) {
      const primarySections = matchedSections.filter((s) => !SECONDARY_KINDS.has(s.kind))
      const secondarySections = matchedSections.filter((s) => SECONDARY_KINDS.has(s.kind))
      list.push({
        release,
        isLatest: index === 0,
        primarySections,
        secondarySections,
        hasCollapsible: primarySections.length > 0 && secondarySections.length > 0,
        visibleCount,
      })
    }
  })

  return list
})

const matchedChangeCount = computed(() =>
  filteredReleases.value.reduce((sum, view) => sum + view.visibleCount, 0),
)

function densitySummary(release: ReleaseEntry): string {
  const ordered: SectionKind[] = ['breaking', 'feat', 'fix', 'docs', 'chore', 'other']
  return ordered
    .filter((kind) => release.counts[kind] > 0)
    .slice(0, 3)
    .map((kind) => copyStrings.value.densityLabel(kind, release.counts[kind]))
    .join(' · ')
}

function toggleCategory(kind: SectionKind | 'all') {
  if (kind === 'all' || activeCategory.value === kind) {
    activeCategory.value = 'all'
  } else {
    activeCategory.value = kind
  }
}

function toggleScope(scope: string) {
  activeScope.value = activeScope.value === scope ? null : scope
}

function clearAllFilters() {
  searchQuery.value = ''
  activeCategory.value = 'all'
  activeScope.value = null
}

function onSearchKeydown(event: KeyboardEvent) {
  if (event.key === 'Enter') {
    if (event.isComposing || event.keyCode === 229) {
      event.preventDefault()
      return
    }
    event.preventDefault()
  }
}

function detailsKey(version: string, kind: SectionKind): string {
  return `${version}:${kind}`
}

function isDetailsOpen(version: string, kind: SectionKind): boolean {
  if (forceOpenSecondary.value) return true
  return Boolean(manualDetailsState[detailsKey(version, kind)])
}

function onDetailsToggle(event: Event, version: string, kind: SectionKind) {
  const target = event.target as HTMLDetailsElement | null
  if (!target) return
  if (!forceOpenSecondary.value) {
    manualDetailsState[detailsKey(version, kind)] = target.open
  }
}

function toggleAllMaintenance() {
  const next = !maintenanceExpanded.value
  maintenanceExpanded.value = next
  for (const rel of releases.value) {
    if (!hasCollapsibleSecondary(rel)) continue
    for (const sec of rel.sections) {
      if (SECONDARY_KINDS.has(sec.kind)) {
        manualDetailsState[detailsKey(rel.version, sec.kind)] = next
      }
    }
  }
}

function jumpToRelease(version: string) {
  if (typeof window === 'undefined' || typeof document === 'undefined') return
  const target = document.getElementById(version)
  if (!target) return
  const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches
  target.scrollIntoView({ behavior: reduced ? 'auto' : 'smooth', block: 'start' })
  window.history.replaceState(null, '', `#${version}`)
}

// Accessible copy helper following Modern Web Guidance copy-button pattern.
const copyStates = reactive<Record<string, 'idle' | 'copied' | 'failed'>>({})
const copyMessages = reactive<Record<string, string>>({})
const copyTimers = new Map<string, ReturnType<typeof setTimeout>>()
let lastAnnouncement = ''

function setCopyFeedback(key: string, ok: boolean) {
  const prev = copyTimers.get(key)
  if (prev) clearTimeout(prev)

  copyStates[key] = 'idle'
  copyMessages[key] = ''

  let message = ok ? copyStrings.value.copied : copyStrings.value.copyFailed
  if (message === lastAnnouncement) {
    message += '\u00A0'
  }
  lastAnnouncement = message

  copyStates[key] = ok ? 'copied' : 'failed'
  requestAnimationFrame(() => {
    copyMessages[key] = message
  })

  copyTimers.set(
    key,
    setTimeout(() => {
      copyStates[key] = 'idle'
      copyMessages[key] = ''
      copyTimers.delete(key)
    }, 2000),
  )
}

async function copyText(key: string, text: string) {
  if (!text) return
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text)
      setCopyFeedback(key, true)
      return
    }
    throw new Error('Clipboard API unavailable')
  } catch {
    setCopyFeedback(key, false)
  }
}

async function copyReleasePermalink(version: string) {
  if (typeof window === 'undefined') return
  const url = `${window.location.origin}${window.location.pathname}#${version}`
  await copyText(`link:${version}`, url)
}

onBeforeUnmount(() => {
  for (const timer of copyTimers.values()) {
    clearTimeout(timer)
  }
  copyTimers.clear()
})
</script>

<template>
  <div class="cl-root">
    <!-- Editorial Header -->
    <header class="cl-header">
      <div class="cl-header-copy">
        <h1 class="cl-title">{{ copyStrings.title }}</h1>
        <p class="cl-subtitle">{{ copyStrings.subtitle }}</p>
      </div>

      <div class="cl-header-actions">
        <div v-if="latestRelease" class="cl-install-pill">
          <span class="cl-install-meta">
            <span class="cl-sr-only">{{ copyStrings.installLabel }}: </span>
            <code class="cl-install-cmd">{{ latestInstallCmd }}</code>
          </span>
          <span class="cl-copy-wrap">
            <button
              type="button"
              class="cl-copy-btn"
              :data-copied="copyStates['install'] === 'copied' ? '' : undefined"
              :data-failed="copyStates['install'] === 'failed' ? '' : undefined"
              :aria-label="copyStrings.copyInstall"
              @click="copyText('install', latestInstallCmd)"
            >
              <svg
                v-if="copyStates['install'] !== 'copied'"
                class="cl-icon"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                stroke-width="1.75"
                stroke-linecap="round"
                stroke-linejoin="round"
                aria-hidden="true"
              >
                <rect x="9" y="9" width="13" height="13" rx="2" ry="2" />
                <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1" />
              </svg>
              <svg
                v-else
                class="cl-icon"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                stroke-width="2"
                stroke-linecap="round"
                stroke-linejoin="round"
                aria-hidden="true"
              >
                <polyline points="20 6 9 17 4 12" />
              </svg>
            </button>
            <span
              class="cl-copy-tip"
              :class="{ 'is-visible': copyStates['install'] && copyStates['install'] !== 'idle' }"
              role="status"
            >{{ copyMessages['install'] || '' }}</span>
          </span>
        </div>

        <div class="cl-meta-links">
          <a
            class="cl-meta-link"
            href="https://github.com/litingyes/manual-browser/releases"
            target="_blank"
            rel="noopener noreferrer"
          >
            <span>{{ copyStrings.releasesLink }}</span>
            <svg
              class="cl-icon-xs"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="1.75"
              stroke-linecap="round"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <path d="M7 17 17 7" />
              <path d="M7 7h10v10" />
            </svg>
          </a>
          <a
            class="cl-meta-link"
            :href="copyStrings.rawHref"
            target="_blank"
            rel="noopener noreferrer"
          >
            <span>{{ copyStrings.rawLink }}</span>
            <svg
              class="cl-icon-xs"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="1.75"
              stroke-linecap="round"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <path d="M7 17 17 7" />
              <path d="M7 7h10v10" />
            </svg>
          </a>
        </div>
      </div>
    </header>

    <!-- Utility Filter & Search Bar -->
    <section class="cl-toolbar" :aria-label="copyStrings.filterGroupLabel">
      <div class="cl-toolbar-top">
        <div class="cl-search-wrap">
          <label :for="searchInputId" class="cl-sr-only">{{ copyStrings.searchLabel }}</label>
          <svg
            class="cl-search-icon"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.75"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <circle cx="11" cy="11" r="8" />
            <path d="m21 21-4.3-4.3" />
          </svg>
          <input
            :id="searchInputId"
            v-model="searchQuery"
            type="search"
            class="cl-search-input"
            :placeholder="copyStrings.searchPlaceholder"
            autocomplete="off"
            spellcheck="false"
            @keydown="onSearchKeydown"
          />
          <button
            v-if="searchQuery"
            type="button"
            class="cl-search-clear"
            :aria-label="copyStrings.clearSearch"
            @click="searchQuery = ''"
          >
            <svg
              class="cl-icon-sm"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="1.75"
              stroke-linecap="round"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <path d="M18 6 6 18" />
              <path d="m6 6 12 12" />
            </svg>
          </button>
        </div>

        <nav v-if="releases.length >= 2" class="cl-jump-nav" :aria-label="copyStrings.jumpTo">
          <span class="cl-jump-label">{{ copyStrings.jumpTo }}</span>
          <a
            v-for="rel in releases"
            :key="rel.version"
            class="cl-jump-pill"
            :href="`#${rel.version}`"
            @click.prevent="jumpToRelease(rel.version)"
          >
            {{ rel.version }}
          </a>
        </nav>
      </div>

      <div class="cl-toolbar-bottom">
        <div class="cl-chip-group" role="group" :aria-label="copyStrings.filterGroupLabel">
          <button
            type="button"
            class="cl-chip"
            :class="{ 'is-active': activeCategory === 'all' }"
            :aria-pressed="activeCategory === 'all'"
            @click="toggleCategory('all')"
          >
            <span>{{ copyStrings.all }}</span>
            <span class="cl-chip-count">{{ totalChangeCount }}</span>
          </button>
          <button
            v-for="kind in presentKinds"
            :key="kind"
            type="button"
            class="cl-chip"
            :class="[`is-${kind}`, { 'is-active': activeCategory === kind }]"
            :aria-pressed="activeCategory === kind"
            @click="toggleCategory(kind)"
          >
            <span class="cl-dot" :class="`cl-dot-${kind}`" aria-hidden="true" />
            <span>{{ copyStrings.kinds[kind] }}</span>
            <span class="cl-chip-count">{{ categoryTotals[kind] }}</span>
          </button>
        </div>

        <div class="cl-toolbar-actions">
          <button
            v-if="activeScope"
            type="button"
            class="cl-active-scope"
            :aria-label="copyStrings.clearScope(activeScope)"
            @click="activeScope = null"
          >
            <span class="cl-mono">{{ activeScope }}</span>
            <svg
              class="cl-icon-xs"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              stroke-linecap="round"
              stroke-linejoin="round"
              aria-hidden="true"
            >
              <path d="M18 6 6 18" />
              <path d="m6 6 12 12" />
            </svg>
          </button>

          <button
            v-if="showMaintenanceToggle && !forceOpenSecondary"
            type="button"
            class="cl-text-btn"
            :aria-expanded="maintenanceExpanded"
            @click="toggleAllMaintenance"
          >
            {{ copyStrings.expandMaint }}
          </button>
          <button
            v-else-if="showMaintenanceToggle && maintenanceExpanded"
            type="button"
            class="cl-text-btn"
            :aria-expanded="true"
            @click="toggleAllMaintenance"
          >
            {{ copyStrings.collapseMaint }}
          </button>

          <button
            v-if="hasFilters"
            type="button"
            class="cl-text-btn cl-reset-btn"
            @click="clearAllFilters"
          >
            {{ copyStrings.resetFilters }}
          </button>
        </div>
      </div>

      <p v-if="hasFilters" class="cl-filter-status" aria-live="polite">
        {{ copyStrings.matchedStatus(matchedChangeCount, totalChangeCount, activeScope, searchQuery.trim()) }}
      </p>
    </section>

    <!-- Timeline Releases -->
    <div v-if="filteredReleases.length > 0" class="cl-timeline">
      <article
        v-for="view in filteredReleases"
        :key="view.release.version"
        class="cl-release"
        :class="{ 'is-latest': view.isLatest }"
      >
        <div class="cl-rail">
          <span class="cl-rail-node" :class="{ 'is-latest': view.isLatest }" aria-hidden="true" />
          <div class="cl-rail-sticky">
            <div class="cl-version-row">
              <h2 :id="view.release.version" class="cl-version">
                {{ view.release.version }}
              </h2>
              <span v-if="view.isLatest" class="cl-latest-pill">{{ copyStrings.latest }}</span>
              <span class="cl-copy-wrap">
                <button
                  type="button"
                  class="cl-permalink-btn"
                  :data-copied="copyStates[`link:${view.release.version}`] === 'copied' ? '' : undefined"
                  :data-failed="copyStates[`link:${view.release.version}`] === 'failed' ? '' : undefined"
                  :aria-label="copyStrings.copyLink(view.release.version)"
                  @click="copyReleasePermalink(view.release.version)"
                >
                  <svg
                    v-if="copyStates[`link:${view.release.version}`] !== 'copied'"
                    class="cl-icon-xs"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    stroke-width="1.75"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                    aria-hidden="true"
                  >
                    <path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71" />
                    <path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" />
                  </svg>
                  <svg
                    v-else
                    class="cl-icon-xs"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    stroke-width="2"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                    aria-hidden="true"
                  >
                    <polyline points="20 6 9 17 4 12" />
                  </svg>
                </button>
                <span
                  class="cl-copy-tip"
                  :class="{
                    'is-visible':
                      copyStates[`link:${view.release.version}`] &&
                      copyStates[`link:${view.release.version}`] !== 'idle',
                  }"
                  role="status"
                >{{ copyMessages[`link:${view.release.version}`] || '' }}</span>
              </span>
            </div>

            <time v-if="view.release.date" :datetime="view.release.date" class="cl-date">
              {{ view.release.date }}
            </time>

            <p class="cl-density">{{ densitySummary(view.release) }}</p>

            <div class="cl-rail-links">
              <a
                class="cl-rail-link"
                :href="`https://github.com/litingyes/manual-browser/releases/tag/${view.release.version}`"
                target="_blank"
                rel="noopener noreferrer"
              >
                <span>{{ copyStrings.releasePage }}</span>
                <svg
                  class="cl-icon-xs"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.75"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  aria-hidden="true"
                >
                  <path d="M7 17 17 7" />
                  <path d="M7 7h10v10" />
                </svg>
              </a>
              <a
                v-if="view.release.compareUrl"
                class="cl-rail-link"
                :href="view.release.compareUrl"
                target="_blank"
                rel="noopener noreferrer"
              >
                <span>
                  {{
                    view.release.compareType === 'commits'
                      ? copyStrings.commitsLabel
                      : copyStrings.compareLabel
                  }}
                </span>
                <svg
                  class="cl-icon-xs"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.75"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  aria-hidden="true"
                >
                  <path d="M7 17 17 7" />
                  <path d="M7 7h10v10" />
                </svg>
              </a>
            </div>
          </div>
        </div>

        <div class="cl-release-body">
          <p v-if="view.release.summary" class="cl-summary">
            <template v-for="(token, sIdx) in view.release.summaryTokens" :key="sIdx">
              <code v-if="token.type === 'code'" class="cl-inline-code">{{ token.value }}</code>
              <a
                v-else-if="token.type === 'link'"
                class="cl-inline-link"
                :href="token.href"
                target="_blank"
                rel="noopener noreferrer"
              >{{ token.value }}</a>
              <template v-else>{{ token.value }}</template>
            </template>
          </p>

          <!-- Primary sections rendered open -->
          <section
            v-for="section in view.primarySections"
            :key="section.kind"
            class="cl-section"
          >
            <h3 class="cl-section-heading">
              <span class="cl-dot" :class="`cl-dot-${section.kind}`" aria-hidden="true" />
              <span>{{ copyStrings.kinds[section.kind] || section.title }}</span>
              <span class="cl-section-count">{{ section.items.length }}</span>
            </h3>
            <ul class="cl-item-list">
              <li
                v-for="(item, idx) in section.items"
                :key="`${view.release.version}-${section.kind}-${idx}`"
                class="cl-item"
              >
                <div class="cl-item-main">
                  <button
                    v-if="item.scope"
                    type="button"
                    class="cl-scope-pill"
                    :class="{ 'is-active': activeScope === item.scope }"
                    :aria-pressed="activeScope === item.scope"
                    :aria-label="copyStrings.scopeBadgeLabel(item.scope, activeScope === item.scope)"
                    @click="toggleScope(item.scope)"
                  >
                    {{ item.scope }}
                  </button>
                  <span class="cl-item-text">
                    <template v-for="(token, tIdx) in item.tokens" :key="tIdx">
                      <code v-if="token.type === 'code'" class="cl-inline-code">{{ token.value }}</code>
                      <a
                        v-else-if="token.type === 'link'"
                        class="cl-inline-link"
                        :href="token.href"
                        target="_blank"
                        rel="noopener noreferrer"
                      >{{ token.value }}</a>
                      <template v-else>{{ token.value }}</template>
                    </template>
                  </span>
                </div>
                <a
                  v-if="item.commit"
                  class="cl-commit"
                  :href="item.commit.url"
                  target="_blank"
                  rel="noopener noreferrer"
                >
                  {{ item.commit.short }}
                </a>
              </li>
            </ul>
          </section>

          <!-- Secondary sections (maintenance/other) -->
          <template v-if="view.hasCollapsible">
            <details
              v-for="section in view.secondarySections"
              :key="section.kind"
              class="cl-details"
              :open="isDetailsOpen(view.release.version, section.kind)"
              @toggle="onDetailsToggle($event, view.release.version, section.kind)"
            >
              <summary class="cl-summary-toggle">
                <svg
                  class="cl-chevron"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="2"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  aria-hidden="true"
                >
                  <polyline points="6 9 12 15 18 9" />
                </svg>
                <span class="cl-dot" :class="`cl-dot-${section.kind}`" aria-hidden="true" />
                <span class="cl-details-label">{{ copyStrings.kinds[section.kind] || section.title }}</span>
                <span class="cl-section-count">{{ section.items.length }}</span>
              </summary>
              <ul class="cl-item-list cl-item-list-nested">
                <li
                  v-for="(item, idx) in section.items"
                  :key="`${view.release.version}-${section.kind}-${idx}`"
                  class="cl-item"
                >
                  <div class="cl-item-main">
                    <button
                      v-if="item.scope"
                      type="button"
                      class="cl-scope-pill"
                      :class="{ 'is-active': activeScope === item.scope }"
                      :aria-pressed="activeScope === item.scope"
                      :aria-label="copyStrings.scopeBadgeLabel(item.scope, activeScope === item.scope)"
                      @click="toggleScope(item.scope)"
                    >
                      {{ item.scope }}
                    </button>
                    <span class="cl-item-text">
                      <template v-for="(token, tIdx) in item.tokens" :key="tIdx">
                        <code v-if="token.type === 'code'" class="cl-inline-code">{{ token.value }}</code>
                        <a
                          v-else-if="token.type === 'link'"
                          class="cl-inline-link"
                          :href="token.href"
                          target="_blank"
                          rel="noopener noreferrer"
                        >{{ token.value }}</a>
                        <template v-else>{{ token.value }}</template>
                      </template>
                    </span>
                  </div>
                  <a
                    v-if="item.commit"
                    class="cl-commit"
                    :href="item.commit.url"
                    target="_blank"
                    rel="noopener noreferrer"
                  >
                    {{ item.commit.short }}
                  </a>
                </li>
              </ul>
            </details>
          </template>
          <template v-else>
            <section
              v-for="section in view.secondarySections"
              :key="section.kind"
              class="cl-section"
            >
              <h3 class="cl-section-heading">
                <span class="cl-dot" :class="`cl-dot-${section.kind}`" aria-hidden="true" />
                <span>{{ copyStrings.kinds[section.kind] || section.title }}</span>
                <span class="cl-section-count">{{ section.items.length }}</span>
              </h3>
              <ul class="cl-item-list">
                <li
                  v-for="(item, idx) in section.items"
                  :key="`${view.release.version}-${section.kind}-${idx}`"
                  class="cl-item"
                >
                  <div class="cl-item-main">
                    <button
                      v-if="item.scope"
                      type="button"
                      class="cl-scope-pill"
                      :class="{ 'is-active': activeScope === item.scope }"
                      :aria-pressed="activeScope === item.scope"
                      :aria-label="copyStrings.scopeBadgeLabel(item.scope, activeScope === item.scope)"
                      @click="toggleScope(item.scope)"
                    >
                      {{ item.scope }}
                    </button>
                    <span class="cl-item-text">
                      <template v-for="(token, tIdx) in item.tokens" :key="tIdx">
                        <code v-if="token.type === 'code'" class="cl-inline-code">{{ token.value }}</code>
                        <a
                          v-else-if="token.type === 'link'"
                          class="cl-inline-link"
                          :href="token.href"
                          target="_blank"
                          rel="noopener noreferrer"
                        >{{ token.value }}</a>
                        <template v-else>{{ token.value }}</template>
                      </template>
                    </span>
                  </div>
                  <a
                    v-if="item.commit"
                    class="cl-commit"
                    :href="item.commit.url"
                    target="_blank"
                    rel="noopener noreferrer"
                  >
                    {{ item.commit.short }}
                  </a>
                </li>
              </ul>
            </section>
          </template>
        </div>
      </article>
    </div>

    <!-- Empty State -->
    <div v-else class="cl-empty">
      <p class="cl-empty-title">{{ copyStrings.emptyTitle }}</p>
      <p class="cl-empty-body">
        {{
          copyStrings.emptyBody(
            searchQuery.trim(),
            activeCategory === 'all' ? null : copyStrings.kinds[activeCategory],
            activeScope,
          )
        }}
      </p>
      <button type="button" class="cl-clear-btn" @click="clearAllFilters">
        {{ copyStrings.clearAll }}
      </button>
    </div>
  </div>
</template>
