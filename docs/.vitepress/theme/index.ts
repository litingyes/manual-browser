import DefaultTheme from 'vitepress/theme'
import type { Theme } from 'vitepress'
import ArchifyDiagram from './ArchifyDiagram.vue'
import ChangelogView from './ChangelogView.vue'
import PromoVideo from './PromoVideo.vue'
import './custom.css'

export default {
  extends: DefaultTheme,
  enhanceApp({ app }) {
    app.component('ArchifyDiagram', ArchifyDiagram)
    app.component('ChangelogView', ChangelogView)
    app.component('PromoVideo', PromoVideo)
  },
} satisfies Theme
