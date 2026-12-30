import DefaultTheme from 'vitepress/theme'
import type { Theme } from 'vitepress'
import ArchifyDiagram from './ArchifyDiagram.vue'
import BlogIndex from './BlogIndex.vue'
import BlogLayout from './BlogLayout.vue'
import ChangelogView from './ChangelogView.vue'
import PromoVideo from './PromoVideo.vue'
import './custom.css'

export default {
  extends: DefaultTheme,
  Layout: BlogLayout,
  enhanceApp({ app }) {
    app.component('ArchifyDiagram', ArchifyDiagram)
    app.component('BlogIndex', BlogIndex)
    app.component('ChangelogView', ChangelogView)
    app.component('PromoVideo', PromoVideo)
  },
} satisfies Theme
