export const SERIES_ROADMAP = [
  {
    order: 1,
    slug: 'why-manual-browser',
    en: {
      title: 'Why I Built manual-browser: When AI Agents Hit Bot Detection',
      summary:
        'Why mainstream browser automation triggers friction on your own accounts, and why acting manual beats fragile patches.',
    },
    zh: {
      title: '为什么我做了 manual-browser：当 AI Agent 撞上人机风控',
      summary:
        '聊聊用自己的账号跑 Agent 却频频被识别的尴尬，以及为什么“先像人再自动化”比打补丁更靠谱。',
    },
  },
  {
    order: 2,
    slug: 'clean-cdp-boundary',
    en: {
      title: 'The Clean CDP Boundary: Zero Runtime.enable and Zero Injection',
      summary:
        'How an outbound domain gate keeps Runtime.* and injected scripts off the wire while retaining reliable @eN observation.',
    },
    zh: {
      title: '洁净 CDP 边界：为什么死守零 Runtime.enable 与零注入',
      summary:
        '拆解 8 域出站守卫如何拦截 Runtime.* 与脚本注入，同时配合离屏标注实现可靠的 @eN 观测。',
    },
  },
  {
    order: 3,
    slug: 'human-pacing-engine',
    en: {
      title: 'Modeling a Human Hand and Mind: L1 Kinematics & L2 Attention',
      summary:
        'Minimum-Jerk mouse paths, Fitts’s Law timing, LogNormal typing with QWERTY typos, reading dwell, and the 3-state HMM.',
    },
    zh: {
      title: '用代码刻画人的手与脑：L1 运动学与 L2 注意力状态机',
      summary:
        '深入 Minimum-Jerk 轨迹、Fitts 定律、带误触纠错的对数正态打字、阅读停留与三态注意力 HMM。',
    },
  },
  {
    order: 4,
    slug: 'chrome-profiles-and-oopif',
    en: {
      title: 'Real Chrome 144+, Owned-Tab Isolation, and Cross-Origin OOPIFs',
      summary:
        'Attaching to DevToolsActivePort without touching personal tabs, strict targetId locking, and two-stage iframe hit-testing.',
    },
    zh: {
      title: '接入本地 Chrome 144+、自有标签页隔离与跨域 OOPIF',
      summary:
        '讲清 DevToolsActivePort 复用登录态、仅限自有标签页边界，以及两阶段跨域 iframe 动作前校验。',
    },
  },
]

const EN_MONTHS = [
  'Jan',
  'Feb',
  'Mar',
  'Apr',
  'May',
  'Jun',
  'Jul',
  'Aug',
  'Sep',
  'Oct',
  'Nov',
  'Dec',
]

function pad2(n) {
  return String(n).padStart(2, '0')
}

export function normalizeBlogDate(value) {
  if (!value) return ''
  if (value instanceof Date) {
    if (Number.isNaN(value.getTime())) return ''
    return `${value.getUTCFullYear()}-${pad2(value.getUTCMonth() + 1)}-${pad2(value.getUTCDate())}`
  }
  if (typeof value === 'string') {
    const trimmed = value.trim()
    const match = /^(\d{4})-(\d{2})-(\d{2})(?:$|[T\s])/.exec(trimmed)
    if (!match) return ''
    const year = Number(match[1])
    const month = Number(match[2])
    const day = Number(match[3])
    if (month < 1 || month > 12 || day < 1 || day > 31) return ''
    const check = new Date(Date.UTC(year, month - 1, day))
    if (
      check.getUTCFullYear() !== year ||
      check.getUTCMonth() !== month - 1 ||
      check.getUTCDate() !== day
    ) {
      return ''
    }
    return `${match[1]}-${match[2]}-${match[3]}`
  }
  return ''
}

export function formatBlogDate(isoDate, locale) {
  const normalized = normalizeBlogDate(isoDate)
  if (!normalized) return ''
  if (locale === 'zh') return normalized
  const [yearStr, monthStr, dayStr] = normalized.split('-')
  const monthIdx = Number(monthStr) - 1
  const day = Number(dayStr)
  return `${EN_MONTHS[monthIdx]} ${day}, ${yearStr}`
}

export function normalizeBlogUrl(url) {
  if (typeof url !== 'string' || !url.trim()) return '/'
  let normalized = url.trim()
  if (!normalized.startsWith('/')) {
    normalized = `/${normalized}`
  }
  normalized = normalized.replace(/\.html$/, '')
  normalized = normalized.replace(/\/index$/, '/')
  if (normalized === '/blog' || normalized === '/zh/blog') {
    normalized = `${normalized}/`
  }
  return normalized
}

function isIndexUrl(url) {
  return url === '/blog/' || url === '/zh/blog/'
}

function comparePosts(a, b) {
  if (a.date !== b.date) {
    return a.date < b.date ? 1 : -1
  }
  const orderA = a.seriesOrder ?? 0
  const orderB = b.seriesOrder ?? 0
  if (orderA !== orderB) {
    return orderB - orderA
  }
  return a.slug.localeCompare(b.slug)
}

function extractSlug(url) {
  const parts = url.split('/').filter(Boolean)
  return parts[parts.length - 1] ?? ''
}

function buildLocaleData(posts, locale) {
  const sorted = [...posts].sort(comparePosts)
  const bySlug = new Map(sorted.map((post) => [post.slug, post]))
  const byOrder = new Map(
    sorted
      .filter((post) => typeof post.seriesOrder === 'number' && post.seriesOrder > 0)
      .map((post) => [post.seriesOrder, post]),
  )

  const series = SERIES_ROADMAP.map((item) => {
    const matched = bySlug.get(item.slug) ?? byOrder.get(item.order) ?? null
    if (matched) {
      return {
        order: item.order,
        slug: matched.slug,
        title: matched.title,
        summary: matched.description || item[locale].summary,
        status: 'published',
        url: matched.url,
        date: matched.date,
        displayDate: matched.displayDate,
        readingTime: matched.readingTime,
      }
    }
    return {
      order: item.order,
      slug: item.slug,
      title: item[locale].title,
      summary: item[locale].summary,
      status: 'planned',
      url: null,
      date: '',
      displayDate: '',
      readingTime: '',
    }
  })

  return {
    posts: sorted,
    series,
  }
}

export function transformBlogPages(rawPages) {
  const buckets = {
    en: [],
    zh: [],
  }

  for (const page of rawPages ?? []) {
    const fm = page?.frontmatter ?? {}
    if (fm.draft === true) continue
    if (fm.blogPost !== true) continue
    const title = typeof fm.title === 'string' ? fm.title.trim() : ''
    if (!title) continue

    const url = normalizeBlogUrl(page.url)
    if (isIndexUrl(url)) continue

    let locale = null
    if (url.startsWith('/zh/blog/')) {
      locale = 'zh'
    } else if (url.startsWith('/blog/')) {
      locale = 'en'
    } else {
      continue
    }

    const date = normalizeBlogDate(fm.date)
    const slug = extractSlug(url)
    const seriesOrder =
      typeof fm.seriesOrder === 'number' && Number.isFinite(fm.seriesOrder)
        ? fm.seriesOrder
        : null
    const tags = Array.isArray(fm.tags)
      ? fm.tags.map((tag) => String(tag).trim()).filter(Boolean)
      : []

    buckets[locale].push({
      slug,
      url,
      title,
      description: typeof fm.description === 'string' ? fm.description.trim() : '',
      date,
      displayDate: formatBlogDate(date, locale),
      readingTime: typeof fm.readingTime === 'string' ? fm.readingTime.trim() : '',
      seriesOrder,
      tags,
    })
  }

  return {
    en: buildLocaleData(buckets.en, 'en'),
    zh: buildLocaleData(buckets.zh, 'zh'),
  }
}
