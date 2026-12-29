import { defineConfig } from 'vitepress'

export default defineConfig({
  title: 'manual-browser',
  base: '/manual-browser/',
  description:
    'Browser automation that acts manual. Human-paced CLI for AI agents on your local Chrome.',
  srcExclude: ['**/superpowers/**'],
  cleanUrls: true,
  lastUpdated: true,

  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: '/manual-browser/favicon.svg' }],
    ['link', { rel: 'apple-touch-icon', sizes: '180x180', href: '/manual-browser/apple-touch-icon.png' }],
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
          { text: 'Guide', link: '/guide/getting-started' },
          { text: 'CLI Reference', link: '/reference/cli' },
          { text: 'Architecture', link: '/reference/architecture' },
          { text: 'Changelog', link: '/changelog' },
        ],
        sidebar: [
          {
            text: 'Guide',
            items: [
              { text: 'Getting Started', link: '/guide/getting-started' },
              { text: 'Chrome Profiles & Tabs', link: '/guide/chrome-profiles' },
              { text: 'Human Pacing Engine', link: '/guide/human-pacing' },
              { text: 'AI Agent Workflows', link: '/guide/ai-agents' },
            ],
          },
          {
            text: 'Reference',
            items: [
              { text: 'CLI & Error Codes', link: '/reference/cli' },
              { text: 'Architecture & Clean CDP', link: '/reference/architecture' },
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
          { text: '指南', link: '/zh/guide/getting-started' },
          { text: 'CLI 参考', link: '/zh/reference/cli' },
          { text: '架构说明', link: '/zh/reference/architecture' },
          { text: '更新日志', link: '/zh/changelog' },
        ],
        sidebar: [
          {
            text: '使用指南',
            items: [
              { text: '快速开始', link: '/zh/guide/getting-started' },
              { text: 'Chrome 配置与标签页', link: '/zh/guide/chrome-profiles' },
              { text: '拟人节奏引擎', link: '/zh/guide/human-pacing' },
              { text: 'AI Agent 工作流', link: '/zh/guide/ai-agents' },
            ],
          },
          {
            text: '参考文档',
            items: [
              { text: 'CLI 命令与错误码', link: '/zh/reference/cli' },
              { text: '系统架构与洁净 CDP', link: '/zh/reference/architecture' },
              { text: '更新日志', link: '/zh/changelog' },
            ],
          },
        ],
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
