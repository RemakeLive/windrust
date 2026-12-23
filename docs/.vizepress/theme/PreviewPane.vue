<script setup lang="ts">
defineProps<{
  open: boolean
  srcdoc: string
}>()

const emit = defineEmits<{
  'update:open': [value: boolean]
}>()
</script>

<template>
  <div class="wr-preview-pane">
    <button
      class="wr-preview-toggle"
      type="button"
      :aria-expanded="open"
      aria-label="Toggle preview"
      @click="emit('update:open', !open)"
    >
      <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
        <path d="M1.5 8S4 3.8 8 3.8 14.5 8 14.5 8 12 12.2 8 12.2 1.5 8 1.5 8z"/><circle cx="8" cy="8" r="1.8"/>
      </svg>Preview
      <svg
        class="wr-chevron"
        :class="{ 'wr-chevron--closed': !open }"
        viewBox="0 0 16 16"
        width="14"
        height="14"
        fill="none"
        stroke="currentColor"
        stroke-width="1.5"
        aria-hidden="true"
      >
        <path d="M4 6.5L8 10.5L12 6.5"/>
      </svg>
    </button>
    <div v-if="open" class="wr-preview-wrap">
      <iframe v-if="srcdoc" class="wr-preview" title="Rendered HTML preview" sandbox="" :srcdoc="srcdoc" />
      <p v-else class="wr-empty">Compile HTML with classes to render a preview.</p>
    </div>
  </div>
</template>
