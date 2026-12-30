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

const copy = computed(() =>
  isZh.value
    ? {
        title: '博客',
        intro:
          '关于 manual-browser 的设计随笔、洁净 CDP 边界、拟人节奏建模与本地 Chrome 工程实践。',
        publishedHeading: '最新文章',
        roadmapHeading: '系列连载路线',
        roadmapIntro: '计划用四篇文章，把「为什么做」到「怎么落到代码」讲透。',
        publishedStatus: '已发布',
        plannedStatus: '规划中',
        readCta: '阅读全文 →',
        partBadge: (order: number) => `${String(order).padStart(2, '0')} / ${String(totalParts.value).padStart(2, '0')}`,
        empty: '第一篇文章正在整理中。',
      }
    : {
        title: 'Blog',
        intro:
          'Engineering essays on why manual-browser exists, the clean CDP boundary, human pacing models, and local Chrome architecture.',
        publishedHeading: 'Published',
        roadmapHeading: 'Series Roadmap',
        roadmapIntro: 'A four-part series covering the motivation, protocol discipline, pacing engine, and Chrome internals.',
        publishedStatus: 'Published',
        plannedStatus: 'Planned',
        readCta: 'Read post →',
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

    <section class="blog-section" aria-labelledby="blog-published-heading">
      <h2 id="blog-published-heading" class="blog-section-heading">
        {{ copy.publishedHeading }}
      </h2>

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
              <span v-if="post.readingTime" class="blog-meta-read">
                {{ post.readingTime }}
              </span>
            </header>

            <h3 class="blog-card-title">
              <a class="blog-card-link" :href="withBase(post.url)">
                {{ post.title }}
              </a>
            </h3>

            <p v-if="post.description" class="blog-card-desc">
              {{ post.description }}
            </p>

            <footer class="blog-card-footer">
              <ul v-if="post.tags.length" class="blog-tag-list" role="list">
                <li v-for="tag in post.tags" :key="tag" class="blog-tag">
                  {{ tag }}
                </li>
              </ul>
              <span class="blog-card-cta" aria-hidden="true">{{ copy.readCta }}</span>
            </footer>
          </article>
        </li>
      </ul>

      <p v-else class="blog-empty">{{ copy.empty }}</p>
    </section>

    <section class="blog-section blog-roadmap-section" aria-labelledby="blog-roadmap-heading">
      <div class="blog-section-head">
        <h2 id="blog-roadmap-heading" class="blog-section-heading">
          {{ copy.roadmapHeading }}
        </h2>
        <p class="blog-section-intro">{{ copy.roadmapIntro }}</p>
      </div>

      <ol class="blog-roadmap-list" role="list">
        <li
          v-for="item in localeData.series"
          :key="item.slug"
          class="blog-roadmap-item"
          :class="{ 'is-published': item.status === 'published', 'is-planned': item.status === 'planned' }"
        >
          <span class="blog-roadmap-index" aria-hidden="true">{{ formatOrder(item.order) }}</span>
          <div class="blog-roadmap-body">
            <div class="blog-roadmap-topline">
              <span
                class="blog-status-pill"
                :class="item.status === 'published' ? 'is-published' : 'is-planned'"
              >
                {{ item.status === 'published' ? copy.publishedStatus : copy.plannedStatus }}
              </span>
              <time v-if="item.date" class="blog-meta-date" :datetime="item.date">
                {{ item.displayDate }}
              </time>
            </div>
            <h3 class="blog-roadmap-title">
              <a v-if="item.status === 'published' && item.url" :href="withBase(item.url)">
                {{ item.title }}
              </a>
              <span v-else>{{ item.title }}</span>
            </h3>
            <p class="blog-roadmap-summary">{{ item.summary }}</p>
          </div>
        </li>
      </ol>
    </section>
  </div>
</template>
