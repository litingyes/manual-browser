import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { defineLoader } from 'vitepress'
// @ts-expect-error Shared ESM script has no accompanying .d.ts declaration.
import { parseChangelog } from '../../../scripts/parse-changelog.mjs'

export interface InlineToken {
  type: 'text' | 'code' | 'link'
  value: string
  href?: string
}

export interface ChangeItem {
  scope: string | null
  rawText: string
  tokens: InlineToken[]
  commit: { short: string; url: string } | null
}

export type SectionKind = 'breaking' | 'feat' | 'fix' | 'docs' | 'chore' | 'other'

export interface ChangeSection {
  kind: SectionKind
  title: string
  items: ChangeItem[]
}

export interface ReleaseEntry {
  version: string
  semver: string
  date: string
  summary: string
  summaryTokens: InlineToken[]
  sections: ChangeSection[]
  compareUrl: string | null
  compareType: 'compare' | 'commits' | null
  counts: Record<SectionKind, number>
  totalChanges: number
}

export interface ParsedChangelog {
  title: string
  intro: string
  releases: ReleaseEntry[]
}

export interface ChangelogBundle {
  en: ParsedChangelog
  zh: ParsedChangelog
}

declare const data: ChangelogBundle
export { data }

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const repoRoot = path.resolve(__dirname, '../../..')
const enPath = path.join(repoRoot, 'CHANGELOG.md')
const zhPath = path.join(repoRoot, 'CHANGELOG.zh-CN.md')

export default defineLoader({
  watch: ['../../../CHANGELOG.md', '../../../CHANGELOG.zh-CN.md'],
  load(): ChangelogBundle {
    const enRaw = fs.existsSync(enPath) ? fs.readFileSync(enPath, 'utf8') : ''
    const zhRaw = fs.existsSync(zhPath) ? fs.readFileSync(zhPath, 'utf8') : ''
    return {
      en: parseChangelog(enRaw, 'en') as ParsedChangelog,
      zh: parseChangelog(zhRaw, 'zh') as ParsedChangelog,
    }
  },
})
