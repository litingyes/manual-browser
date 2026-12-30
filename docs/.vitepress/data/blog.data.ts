import { createContentLoader } from 'vitepress'
// @ts-expect-error Shared ESM script has no accompanying .d.ts declaration.
import { transformBlogPages } from '../../../scripts/blog-model.mjs'

export interface BlogPostEntry {
  slug: string
  url: string
  title: string
  description: string
  date: string
  displayDate: string
  readingTime: string
  seriesOrder: number | null
  tags: string[]
}

export interface BlogSeriesItem {
  order: number
  slug: string
  title: string
  summary: string
  status: 'published' | 'planned'
  url: string | null
  date: string
  displayDate: string
  readingTime: string
}

export interface BlogLocaleData {
  posts: BlogPostEntry[]
  series: BlogSeriesItem[]
}

export interface BlogBundle {
  en: BlogLocaleData
  zh: BlogLocaleData
}

declare const data: BlogBundle
export { data }

export default createContentLoader(['blog/*.md', 'zh/blog/*.md'], {
  transform(rawData) {
    return transformBlogPages(rawData) as BlogBundle
  },
})
