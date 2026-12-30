<script setup lang="ts">
import { computed } from 'vue'
import { useData, withBase } from 'vitepress'
import { data as blogData } from '../data/blog.data'

const props = defineProps<{
  locale?: 'en' | 'zh'
}>()

const { lang } = useData()

const resolvedLocale = computed<'en' | 'zh'>(() => {
  if (props.locale) return props.locale
  return lang.value.toLowerCase().startsWith('zh') ? 'zh' : 'en'
})

const isZh = computed(() => resolvedLocale.value === 'zh')
const localeData = computed(() => blogData[resolvedLocale.value])
const totalParts = computed(() => localeData.value.series.length)
const publishedSeriesCount = computed(
  () => localeData.value.series.filter((item) => item.status === 'published').length,
)

const copy = computed(() =>
  isZh.value
    ? {
        title: '博客',
        intro:
          '关于 manual-browser 的设计随笔、洁净 CDP 边界、拟人节奏建模与本地 Chrome 工程实践。',
        publishedHeading: '最新文章',
        postCount: (n: number) => `${n} 篇`,
        jumpToSeries: '系列连载 ↓',
        roadmapHeading: '系列连载',
        roadmapIntro: '四篇连载，按顺序从「为什么」读到「工程实现」。',
        seriesProgress: (done: number, total: number) => `${done} / ${total}`,
        publishedStatus: '已发布',
        plannedStatus: '规划中',
        readCtaText: '阅读全文',
        partBadge: (order: number) => `${String(order).padStart(2, '0')} / ${String(totalParts.value).padStart(2, '0')}`,
        empty: '第一篇文章正在整理中。',
      }
    : {
        title: 'Blog',
        intro:
          'Engineering essays on why manual-browser exists, the clean CDP boundary, human pacing models, and local Chrome architecture.',
        publishedHeading: 'Published',
        postCount: (n: number) => (n === 1 ? '1 post' : `${n} posts`),
        jumpToSeries: 'Series ↓',
        roadmapHeading: 'Series Roadmap',
        roadmapIntro: 'Four parts in reading order, from motivation to Chrome internals.',
        seriesProgress: (done: number, total: number) => `${done} / ${total}`,
        publishedStatus: 'Published',
        plannedStatus: 'Planned',
        readCtaText: 'Read post',
        partBadge: (order: number) => `${String(order).padStart(2, '0')} / ${String(totalParts.value).padStart(2, '0')}`,
        empty: 'The first post is on the way.',
      },
)

function formatOrder(order: number): string {
  return String(order).padStart(2, '0')
}
</script>

<template>
  <div class="blog-index-root">
    <header class="blog-index-header">
      <h1 class="blog-index-title">{{ copy.title }}</h1>
      <p class="blog-index-intro">{{ copy.intro }}</p>
    </header>

    <div class="blog-index-layout">
      <section class="blog-section blog-posts-section" aria-labelledby="blog-published-heading">
        <div class="blog-section-bar">
          <h2 id="blog-published-heading" class="blog-section-heading">
            {{ copy.publishedHeading }}
          </h2>
          <span class="blog-section-count">{{ copy.postCount(localeData.posts.length) }}</span>
          <a class="blog-series-jump" href="#blog-roadmap-heading">{{ copy.jumpToSeries }}</a>
        </div>

        <ul v-if="localeData.posts.length" class="blog-post-list" role="list">
          <li v-for="post in localeData.posts" :key="post.url">
            <article class="blog-card">
              <header class="blog-card-meta">
                <span v-if="post.seriesOrder !== null" class="blog-series-badge">
                  {{ copy.partBadge(post.seriesOrder) }}
                </span>
                <time v-if="post.date" class="blog-meta-date" :datetime="post.date">
                  {{ post.displayDate }}
                </time>
              </header>

              <h3 class="blog-card-title">
                <a class="blog-card-link" :href="withBase(post.url)">
                  {{ post.title }}
                </a>
              </h3>

              <p v-if="post.description" class="blog-card-desc">
                {{ post.description }}
              </p>

              <ul v-if="post.tags.length" class="blog-tag-list blog-card-tags" role="list">
                <li v-for="tag in post.tags" :key="tag" class="blog-tag">
                  {{ tag }}
                </li>
              </ul>

              <footer class="blog-card-footer">
                <span v-if="post.readingTime" class="blog-meta-read">
                  {{ post.readingTime }}
                </span>
                <span class="blog-card-cta" aria-hidden="true">
                  <span>{{ copy.readCtaText }}</span>
                  <span class="blog-cta-arrow">→</span>
                </span>
              </footer>
            </article>
          </li>
        </ul>

        <p v-else class="blog-empty">{{ copy.empty }}</p>
      </section>

      <aside class="blog-section blog-roadmap-section" aria-labelledby="blog-roadmap-heading">
        <div class="blog-roadmap-panel">
          <div class="blog-roadmap-head">
            <h2 id="blog-roadmap-heading" class="blog-section-heading">
              {{ copy.roadmapHeading }}
            </h2>
            <span class="blog-roadmap-progress">
              {{ copy.seriesProgress(publishedSeriesCount, totalParts) }}
            </span>
          </div>
          <p class="blog-section-intro">{{ copy.roadmapIntro }}</p>

          <ol class="blog-roadmap-list" role="list">
            <li
              v-for="item in localeData.series"
              :key="item.slug"
              class="blog-roadmap-item"
              :class="{ 'is-published': item.status === 'published', 'is-planned': item.status === 'planned' }"
            >
              <span class="blog-roadmap-index" aria-hidden="true">{{ formatOrder(item.order) }}</span>
              <div class="blog-roadmap-body">
                <h3 class="blog-roadmap-title">
                  <a
                    v-if="item.status === 'published' && item.url"
                    class="blog-roadmap-link"
                    :href="withBase(item.url)"
                  >
                    {{ item.title }}
                  </a>
                  <span v-else>{{ item.title }}</span>
                </h3>
                <div v-if="item.status === 'published'" class="blog-roadmap-meta">
                  <span v-if="item.readingTime" class="blog-meta-read">
                    {{ item.readingTime }}
                  </span>
                  <time v-if="item.date" class="blog-meta-date" :datetime="item.date">
                    {{ item.displayDate }}
                  </time>
                </div>
                <template v-else>
                  <div class="blog-roadmap-meta">
                    <span class="blog-status-pill is-planned">{{ copy.plannedStatus }}</span>
                  </div>
                  <p class="blog-roadmap-summary">{{ item.summary }}</p>
                </template>
              </div>
            </li>
          </ol>
        </div>
      </aside>
    </div>
  </div>
</template>
