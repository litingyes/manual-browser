import DefaultTheme from 'vitepress/theme'
import type { Theme } from 'vitepress'
import ArchifyDiagram from './ArchifyDiagram.vue'
import ChangelogView from './ChangelogView.vue'
import './custom.css'

export default {
  extends: DefaultTheme,
  enhanceApp({ app }) {
    app.component('ArchifyDiagram', ArchifyDiagram)
    app.component('ChangelogView', ChangelogView)
  },
} satisfies Theme
