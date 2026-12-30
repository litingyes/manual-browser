<script setup lang="ts">
import { computed } from 'vue'
import DefaultTheme from 'vitepress/theme'
import { useData, withBase } from 'vitepress'
import { data as blogData } from '../data/blog.data'

const { Layout } = DefaultTheme
const { frontmatter, lang, page } = useData()

const isBlogPost = computed(() => frontmatter.value?.blogPost === true)

const resolvedLocale = computed<'en' | 'zh'>(() => {
  const rel = page.value.relativePath || ''
  if (rel.startsWith('zh/')) return 'zh'
  return lang.value.toLowerCase().startsWith('zh') ? 'zh' : 'en'
})

const isZh = computed(() => resolvedLocale.value === 'zh')
const localeData = computed(() => blogData[resolvedLocale.value])

const currentUrl = computed(() => {
  const rel = (page.value.relativePath || '').replace(/\\/g, '/')
  return `/${rel}`.replace(/\.md$/, '').replace(/\/index$/, '/')
})

const currentPost = computed(() => {
  const url = currentUrl.value
  const slug = url.split('/').filter(Boolean).pop() ?? ''
  return (
    localeData.value.posts.find((post) => post.url === url || post.slug === slug) ?? null
  )
})

const totalParts = computed(() => localeData.value.series.length)

const seriesOrder = computed<number | null>(() => {
  if (currentPost.value?.seriesOrder !== null && currentPost.value?.seriesOrder !== undefined) {
    return currentPost.value.seriesOrder
  }
  const fmOrder = frontmatter.value?.seriesOrder
  return typeof fmOrder === 'number' && Number.isFinite(fmOrder) ? fmOrder : null
})

const postDate = computed(() => {
  if (currentPost.value?.date) return currentPost.value.date
  const raw = frontmatter.value?.date
  if (typeof raw === 'string') return raw.slice(0, 10)
  return ''
})

const postDisplayDate = computed(() => {
  if (currentPost.value?.displayDate) return currentPost.value.displayDate
  return postDate.value
})

const readingTime = computed(() => {
  if (currentPost.value?.readingTime) return currentPost.value.readingTime
  return typeof frontmatter.value?.readingTime === 'string'
    ? frontmatter.value.readingTime
    : ''
})

const tags = computed<string[]>(() => {
  if (currentPost.value?.tags?.length) return currentPost.value.tags
  return Array.isArray(frontmatter.value?.tags)
    ? frontmatter.value.tags.map((tag: unknown) => String(tag).trim()).filter(Boolean)
    : []
})

const blogIndexHref = computed(() => (isZh.value ? '/zh/blog/' : '/blog/'))
const gettingStartedHref = computed(() =>
  isZh.value ? '/zh/guide/getting-started' : '/guide/getting-started',
)
const architectureHref = computed(() =>
  isZh.value ? '/zh/reference/architecture' : '/reference/architecture',
)

const copy = computed(() =>
  isZh.value
    ? {
        backNav: '博客返回导航',
        backLabel: '返回博客列表',
        partLabel: (order: number) =>
          `系列 ${String(order).padStart(2, '0')} / ${String(totalParts.value).padStart(2, '0')}`,
        footerAria: '系列连载与延伸阅读',
        footerHeading: `系列连载（共 ${totalParts.value} 篇）`,
        readingNow: '当前阅读',
        comingSoon: '即将更新',
        nextStepsTitle: '继续了解 manual-browser',
        gettingStarted: '快速开始 →',
        architecture: '系统架构与洁净 CDP →',
      }
    : {
        backNav: 'Blog return',
        backLabel: 'All posts',
        partLabel: (order: number) =>
          `Part ${String(order).padStart(2, '0')} / ${String(totalParts.value).padStart(2, '0')}`,
        footerAria: 'Series and next steps',
        footerHeading: `In This Series (${totalParts.value} Parts)`,
        readingNow: 'Reading',
        comingSoon: 'Coming soon',
        nextStepsTitle: 'Explore manual-browser',
        gettingStarted: 'Getting Started →',
        architecture: 'Architecture & Clean CDP →',
      },
)

function isCurrentSeriesItem(itemUrl: string | null, itemSlug: string): boolean {
  if (itemUrl && itemUrl === currentUrl.value) return true
  if (currentPost.value && itemSlug === currentPost.value.slug) return true
  return false
}

function formatOrder(order: number): string {
  return String(order).padStart(2, '0')
}
</script>

<template>
  <Layout>
    <template #doc-before>
      <div v-if="isBlogPost" class="blog-post-header">
        <div class="blog-post-topbar">
          <nav class="blog-breadcrumb" :aria-label="copy.backNav">
            <a class="blog-back-link" :href="withBase(blogIndexHref)">
              <span class="blog-back-arrow" aria-hidden="true">←</span>
              <span>{{ copy.backLabel }}</span>
            </a>
          </nav>

          <div class="blog-post-meta">
            <span v-if="seriesOrder !== null" class="blog-series-badge">
              {{ copy.partLabel(seriesOrder) }}
            </span>
            <time v-if="postDate" class="blog-meta-date" :datetime="postDate">
              {{ postDisplayDate }}
            </time>
            <span v-if="readingTime" class="blog-meta-read">
              {{ readingTime }}
            </span>
          </div>
        </div>

        <ul v-if="tags.length" class="blog-tag-list blog-post-tags" role="list">
          <li v-for="tag in tags" :key="tag" class="blog-tag">
            {{ tag }}
          </li>
        </ul>
      </div>
    </template>

    <template #doc-after>
      <aside v-if="isBlogPost" class="blog-post-footer" :aria-label="copy.footerAria">
        <h2 class="blog-footer-heading">{{ copy.footerHeading }}</h2>

        <ol class="blog-footer-series" role="list">
          <li
            v-for="item in localeData.series"
            :key="item.slug"
            class="blog-footer-series-item"
            :class="{
              'is-current': isCurrentSeriesItem(item.url, item.slug),
              'is-planned': item.status === 'planned',
            }"
            :aria-current="isCurrentSeriesItem(item.url, item.slug) ? 'page' : undefined"
          >
            <span class="blog-footer-order" aria-hidden="true">{{ formatOrder(item.order) }}</span>
            <div class="blog-footer-item-body">
              <a
                v-if="item.status === 'published' && item.url && !isCurrentSeriesItem(item.url, item.slug)"
                class="blog-footer-item-link"
                :href="withBase(item.url)"
              >
                {{ item.title }}
              </a>
              <span v-else class="blog-footer-item-title">{{ item.title }}</span>
            </div>
            <span
              v-if="isCurrentSeriesItem(item.url, item.slug)"
              class="blog-status-pill is-current"
            >
              {{ copy.readingNow }}
            </span>
            <span v-else-if="item.status === 'planned'" class="blog-status-pill is-planned">
              {{ copy.comingSoon }}
            </span>
          </li>
        </ol>

        <div class="blog-next-steps">
          <span class="blog-next-steps-label">{{ copy.nextStepsTitle }}</span>
          <div class="blog-next-steps-links">
            <a class="blog-cta-link is-primary" :href="withBase(gettingStartedHref)">
              {{ copy.gettingStarted }}
            </a>
            <a class="blog-cta-link" :href="withBase(architectureHref)">
              {{ copy.architecture }}
            </a>
          </div>
        </div>
      </aside>
    </template>
  </Layout>
</template>
