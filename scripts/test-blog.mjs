import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import {
  SERIES_ROADMAP,
  formatBlogDate,
  normalizeBlogDate,
  normalizeBlogUrl,
  transformBlogPages,
} from './blog-model.mjs'

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const repoRoot = path.resolve(__dirname, '..')
const enBlogDir = path.join(repoRoot, 'docs', 'blog')
const zhBlogDir = path.join(repoRoot, 'docs', 'zh', 'blog')

// 1. YAML Date coercion & UTC-safe formatting
assert.equal(normalizeBlogDate(new Date('2026-12-30T00:00:00.000Z')), '2026-12-30')
assert.equal(normalizeBlogDate('2026-12-30'), '2026-12-30')
assert.equal(normalizeBlogDate('2026-01-01T18:30:00+08:00'), '2026-01-01')
assert.equal(normalizeBlogDate('2026-02-30'), '')
assert.equal(normalizeBlogDate('not-a-date'), '')
assert.equal(normalizeBlogDate(null), '')
assert.equal(formatBlogDate('2026-12-30', 'zh'), '2026-12-30')
assert.equal(formatBlogDate('2026-12-30', 'en'), 'Dec 30, 2026')
assert.equal(formatBlogDate('2026-01-01', 'en'), 'Jan 1, 2026')

// 2. Clean URL normalization
assert.equal(normalizeBlogUrl('/blog/why-manual-browser.html'), '/blog/why-manual-browser')
assert.equal(normalizeBlogUrl('zh/blog/why-manual-browser.html'), '/zh/blog/why-manual-browser')
assert.equal(normalizeBlogUrl('/blog/index.html'), '/blog/')
assert.equal(normalizeBlogUrl('/zh/blog/index'), '/zh/blog/')
assert.equal(normalizeBlogUrl('/blog'), '/blog/')
assert.equal(normalizeBlogUrl('/zh/blog'), '/zh/blog/')

// 3. Index filtering, draft filtering, locale split, deterministic sorting & roadmap merge
const synthetic = transformBlogPages([
  {
    url: '/blog/index.html',
    frontmatter: { title: 'Blog', blogPost: true, date: '2026-12-30' },
  },
  {
    url: '/zh/blog/',
    frontmatter: { title: '博客', blogPost: true, date: '2026-12-30' },
  },
  {
    url: '/blog/secret-draft.html',
    frontmatter: {
      title: 'Hidden Draft',
      blogPost: true,
      draft: true,
      date: '2026-12-31',
    },
  },
  {
    url: '/blog/missing-flag.html',
    frontmatter: { title: 'Not Marked As Post', date: '2026-12-30' },
  },
  {
    url: '/blog/missing-title.html',
    frontmatter: { blogPost: true, date: '2026-12-30' },
  },
  {
    url: '/guide/getting-started.html',
    frontmatter: { title: 'Getting Started', blogPost: true, date: '2026-12-30' },
  },
  {
    url: '/blog/alpha-note.html',
    frontmatter: {
      title: 'Alpha Note',
      description: 'Same day alpha.',
      date: new Date('2026-12-30T00:00:00.000Z'),
      blogPost: true,
      readingTime: '4 min read',
      tags: ['alpha', ''],
    },
  },
  {
    url: '/blog/why-manual-browser.html',
    frontmatter: {
      title: 'Why I Built manual-browser',
      description: 'Live summary.',
      date: '2026-12-30',
      blogPost: true,
      seriesOrder: 1,
      readingTime: '6 min read',
      tags: ['Agent', 'CDP'],
    },
  },
  {
    url: '/blog/clean-cdp-boundary.html',
    frontmatter: {
      title: 'Clean CDP Deep Dive',
      description: 'Part 2 summary.',
      date: '2026-12-31',
      blogPost: true,
      seriesOrder: 2,
      readingTime: '8 min read',
      tags: ['CDP'],
    },
  },
  {
    url: '/zh/blog/why-manual-browser.html',
    frontmatter: {
      title: '为什么我做了 manual-browser',
      description: '中文摘要。',
      date: '2026-12-30',
      blogPost: true,
      seriesOrder: 1,
      readingTime: '6 分钟',
      tags: ['Agent', 'CDP'],
    },
  },
])

assert.deepEqual(
  synthetic.en.posts.map((p) => p.slug),
  ['clean-cdp-boundary', 'why-manual-browser', 'alpha-note'],
)
assert.equal(synthetic.en.posts[1].displayDate, 'Dec 30, 2026')
assert.deepEqual(synthetic.en.posts[2].tags, ['alpha'])
assert.deepEqual(
  synthetic.zh.posts.map((p) => p.slug),
  ['why-manual-browser'],
)
assert.equal(synthetic.zh.posts[0].displayDate, '2026-12-30')

assert.equal(SERIES_ROADMAP.length, 4)
assert.equal(synthetic.en.series.length, 4)
assert.equal(synthetic.en.series[0].status, 'published')
assert.equal(synthetic.en.series[0].url, '/blog/why-manual-browser')
assert.equal(synthetic.en.series[0].summary, 'Live summary.')
assert.equal(synthetic.en.series[1].status, 'published')
assert.equal(synthetic.en.series[1].url, '/blog/clean-cdp-boundary')
assert.equal(synthetic.en.series[2].status, 'planned')
assert.equal(synthetic.en.series[2].url, null)
assert.equal(synthetic.zh.series[0].status, 'published')
assert.equal(synthetic.zh.series[0].url, '/zh/blog/why-manual-browser')
assert.equal(synthetic.zh.series[1].status, 'planned')
assert.equal(synthetic.zh.series[1].url, null)

// 4. Repository content parity, frontmatter contract, and single-H1 check
function listPostFiles(dir) {
  assert.ok(fs.existsSync(dir), `Expected directory to exist: ${dir}`)
  return fs
    .readdirSync(dir)
    .filter((name) => name.endsWith('.md') && name !== 'index.md')
    .sort()
}

function parseFrontmatterAndBody(raw, filePath) {
  const match = /^---\r?\n([\s\S]*?)\r?\n---\r?\n([\s\S]*)$/.exec(raw)
  assert.ok(match, `Missing YAML frontmatter in ${filePath}`)
  return { frontmatterText: match[1], body: match[2] }
}

function countMarkdownH1(body) {
  const lines = body.split(/\r?\n/)
  let inFence = false
  let count = 0
  for (const line of lines) {
    if (/^\s*```/.test(line)) {
      inFence = !inFence
      continue
    }
    if (!inFence && /^# [^#]/.test(line)) {
      count += 1
    }
  }
  return count
}

const enFiles = listPostFiles(enBlogDir)
const zhFiles = listPostFiles(zhBlogDir)
assert.ok(enFiles.length >= 1, 'Expected at least one English blog post')
assert.deepEqual(enFiles, zhFiles, 'EN and ZH blog post filenames must match 1:1')

const requiredPatterns = [
  { label: 'title', re: /^title:\s*.+$/m },
  { label: 'description', re: /^description:\s*.+$/m },
  { label: 'quoted YYYY-MM-DD date', re: /^date:\s*["']\d{4}-\d{2}-\d{2}["']\s*$/m },
  { label: 'blogPost: true', re: /^blogPost:\s*true\s*$/m },
  { label: 'readingTime', re: /^readingTime:\s*.+$/m },
  { label: 'sidebar: false', re: /^sidebar:\s*false\s*$/m },
  { label: 'prev: false', re: /^prev:\s*false\s*$/m },
  { label: 'next: false', re: /^next:\s*false\s*$/m },
  { label: 'pageClass: blog-post-page', re: /^pageClass:\s*blog-post-page\s*$/m },
]

for (const file of enFiles) {
  for (const dir of [enBlogDir, zhBlogDir]) {
    const filePath = path.join(dir, file)
    const raw = fs.readFileSync(filePath, 'utf8')
    const { frontmatterText, body } = parseFrontmatterAndBody(raw, filePath)
    for (const check of requiredPatterns) {
      assert.match(
        frontmatterText,
        check.re,
        `${filePath} frontmatter missing ${check.label}`,
      )
    }
    const dateMatch = /^date:\s*["'](\d{4}-\d{2}-\d{2})["']\s*$/m.exec(frontmatterText)
    assert.ok(
      dateMatch && normalizeBlogDate(dateMatch[1]) === dateMatch[1],
      `${filePath} has invalid calendar date`,
    )
    const h1Count = countMarkdownH1(body)
    assert.equal(h1Count, 1, `${filePath} must contain exactly one H1 heading (found ${h1Count})`)
  }
}

console.log(`blog-model tests passed (${enFiles.length} bilingual post(s) verified).`)
