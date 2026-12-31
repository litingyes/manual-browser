import { defineConfig } from 'vitepress'

const SITE_URL = 'https://manual-browser.litingyes.dev'

export default defineConfig({
  title: 'manual-browser',
  description:
    'Browser automation that acts manual. Human-paced CLI for AI agents on your local Chrome.',
  srcExclude: ['**/superpowers/**'],
  cleanUrls: true,
  lastUpdated: true,
  sitemap: {
    hostname: SITE_URL,
  },
  transformHead({ pageData }) {
    if (pageData.isNotFound || pageData.relativePath === '404.md') {
      return []
    }
    const routePath = pageData.relativePath
      .replace(/\\/g, '/')
      .replace(/(^|\/)index\.md$/, '$1')
      .replace(/\.md$/, '')
    const canonicalUrl = `${SITE_URL}/${routePath}`
    return [
      ['link', { rel: 'canonical', href: canonicalUrl }],
      ['meta', { property: 'og:url', content: canonicalUrl }],
    ]
  },

  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: '/favicon.svg' }],
    ['link', { rel: 'apple-touch-icon', sizes: '180x180', href: '/apple-touch-icon.png' }],
    ['meta', { property: 'og:type', content: 'website' }],
    ['meta', { property: 'og:title', content: 'manual-browser — Browser automation that acts manual.' }],
    [
      'meta',
      {
        property: 'og:description',
        content: 'Human-paced CLI for AI agents on your local Chrome. Pure CDP, zero Runtime.enable, zero DOM injection.',
      },
    ],
    ['meta', { property: 'og:image', content: `${SITE_URL}/media/manual-browser-promo-poster.jpg` }],
    ['meta', { name: 'twitter:card', content: 'summary_large_image' }],
    ['meta', { name: 'twitter:title', content: 'manual-browser — Browser automation that acts manual.' }],
    [
      'meta',
      {
        name: 'twitter:description',
        content: 'Human-paced CLI for AI agents on your local Chrome. Pure CDP, zero Runtime.enable, zero DOM injection.',
      },
    ],
    ['meta', { name: 'twitter:image', content: `${SITE_URL}/media/manual-browser-promo-poster.jpg` }],
  ],

  themeConfig: {
    logo: {
      light: '/logo-light.svg',
      dark: '/logo-dark.svg',
      alt: 'manual-browser',
    },
    search: {
      provider: 'local',
    },
    socialLinks: [
      { icon: 'github', link: 'https://github.com/litingyes/manual-browser' },
    ],
  },

  locales: {
    root: {
      label: 'English',
      lang: 'en-US',
      themeConfig: {
        nav: [
          {
            text: 'Guide',
            link: '/guide/getting-started',
            activeMatch: '^/guide/(getting-started|chrome-profiles|site-presets|ai-agents)',
          },
          {
            text: 'Concepts',
            link: '/reference/architecture',
            activeMatch: '^/(guide/human-pacing|reference/architecture)',
          },
          {
            text: 'CLI Reference',
            link: '/reference/cli',
            activeMatch: '^/reference/cli',
          },
          {
            text: 'Blog',
            link: '/blog/',
            activeMatch: '^/blog(?:/|$)',
          },
          {
            text: 'Changelog',
            link: '/changelog',
            activeMatch: '^/changelog',
          },
        ],
        sidebar: [
          {
            text: 'Guide',
            items: [
              { text: 'Getting Started', link: '/guide/getting-started' },
              { text: 'Chrome Profiles & Tabs', link: '/guide/chrome-profiles' },
              { text: 'Site Presets', link: '/guide/site-presets' },
              { text: 'AI Agent Workflows', link: '/guide/ai-agents' },
            ],
          },
          {
            text: 'Core Concepts',
            items: [
              { text: 'Human Pacing Engine', link: '/guide/human-pacing' },
              { text: 'Architecture & Clean CDP', link: '/reference/architecture' },
            ],
          },
          {
            text: 'Reference',
            items: [
              { text: 'CLI & Error Codes', link: '/reference/cli' },
            ],
          },
          {
            text: 'Releases',
            items: [
              { text: 'Changelog', link: '/changelog' },
            ],
          },
        ],
        footer: {
          message: 'Released under the MIT License.',
          copyright: 'Copyright © 2026 manual-browser contributors',
        },
      },
    },
    zh: {
      label: '简体中文',
      lang: 'zh-CN',
      link: '/zh/',
      description: '像真人一样操作的浏览器自动化 CLI：在本地 Chrome 上为 AI Agent 提供拟人节奏控制。',
      themeConfig: {
        nav: [
          {
            text: '使用指南',
            link: '/zh/guide/getting-started',
            activeMatch: '^/zh/guide/(getting-started|chrome-profiles|site-presets|ai-agents)',
          },
          {
            text: '核心原理',
            link: '/zh/reference/architecture',
            activeMatch: '^/zh/(guide/human-pacing|reference/architecture)',
          },
          {
            text: 'CLI 参考',
            link: '/zh/reference/cli',
            activeMatch: '^/zh/reference/cli',
          },
          {
            text: '博客',
            link: '/zh/blog/',
            activeMatch: '^/zh/blog(?:/|$)',
          },
          {
            text: '更新日志',
            link: '/zh/changelog',
            activeMatch: '^/zh/changelog',
          },
        ],
        sidebar: [
          {
            text: '使用指南',
            items: [
              { text: '快速开始', link: '/zh/guide/getting-started' },
              { text: 'Chrome 配置与标签页', link: '/zh/guide/chrome-profiles' },
              { text: '站点预设', link: '/zh/guide/site-presets' },
              { text: 'AI Agent 工作流', link: '/zh/guide/ai-agents' },
            ],
          },
          {
            text: '核心原理',
            items: [
              { text: '拟人节奏引擎', link: '/zh/guide/human-pacing' },
              { text: '系统架构与洁净 CDP', link: '/zh/reference/architecture' },
            ],
          },
          {
            text: '参考文档',
            items: [
              { text: 'CLI 命令与错误码', link: '/zh/reference/cli' },
            ],
          },
          {
            text: '版本记录',
            items: [
              { text: '更新日志', link: '/zh/changelog' },
            ],
          },
        ],
        returnToTopLabel: '回到顶部',
        sidebarMenuLabel: '菜单',
        darkModeSwitchLabel: '主题',
        lightModeSwitchTitle: '切换到浅色模式',
        darkModeSwitchTitle: '切换到深色模式',
        langMenuLabel: '多语言',
        docFooter: {
          prev: '上一页',
          next: '下一页',
        },
        outline: {
          label: '页面导航',
        },
        lastUpdated: {
          text: '最后更新',
        },
        footer: {
          message: '基于 MIT 许可证开源发布。',
          copyright: 'Copyright © 2026 manual-browser contributors',
        },
      },
    },
  },
})
