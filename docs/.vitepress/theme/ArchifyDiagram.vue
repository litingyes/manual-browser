<script setup lang="ts">
import { computed } from 'vue'
import { useData, withBase } from 'vitepress'

const props = defineProps<{
  name: string
  alt: string
  caption?: string
  locale?: 'en' | 'zh'
}>()

const { lang } = useData()

const resolvedLocale = computed<'en' | 'zh'>(() => {
  if (props.locale) return props.locale
  return lang.value.toLowerCase().startsWith('zh') ? 'zh' : 'en'
})

const lightSrc = computed(() =>
  withBase(`/diagrams/${resolvedLocale.value}/${props.name}-light.svg`),
)
const darkSrc = computed(() =>
  withBase(`/diagrams/${resolvedLocale.value}/${props.name}-dark.svg`),
)
const interactiveHref = computed(() =>
  withBase(`/diagrams/${resolvedLocale.value}/${props.name}.html`),
)
const openLabel = computed(() =>
  resolvedLocale.value === 'zh' ? '打开交互视图 ↗' : 'Open interactive diagram ↗',
)
</script>

<template>
  <figure class="archify-diagram">
    <div class="archify-diagram-header">
      <span class="archify-diagram-title">{{ alt }}</span>
      <a
        class="archify-diagram-link"
        :href="interactiveHref"
        target="_blank"
        rel="noopener noreferrer"
      >
        {{ openLabel }}
      </a>
    </div>
    <div class="archify-diagram-stage">
      <img
        class="archify-img archify-img-light"
        :src="lightSrc"
        :alt="alt"
        loading="lazy"
        decoding="async"
      />
      <img
        class="archify-img archify-img-dark"
        :src="darkSrc"
        :alt="alt"
        loading="lazy"
        decoding="async"
      />
    </div>
    <figcaption v-if="caption" class="archify-diagram-caption">
      {{ caption }}
    </figcaption>
  </figure>
</template>
