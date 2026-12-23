<script setup lang="ts">
import { computed } from 'vue'

const props = withDefaults(defineProps<{
  modelValue: string
  highlighted: string
  id: string
  ariaLabel?: string
  placeholder?: string
  compact?: boolean
  collapsed?: boolean
  maxlength?: number
}>(), {
  maxlength: 100_000
})

const emit = defineEmits<{
  'update:modelValue': [value: string]
}>()

const lineNumbers = computed(() =>
  Array.from({ length: props.modelValue.split('\n').length }, (_, index) => index + 1).join('\n')
)

function onInput(event: Event) {
  emit('update:modelValue', (event.target as HTMLTextAreaElement).value)
}

function syncScroll(event: Event) {
  const code = (event.currentTarget as HTMLElement).closest('.wr-code')
  const target = event.target as HTMLTextAreaElement
  const gutterElement = code?.querySelector<HTMLElement>('.wr-gutter')
  if (gutterElement) gutterElement.scrollTop = target.scrollTop
  const highlightElement = code?.querySelector<HTMLElement>('.wr-highlight')
  if (highlightElement) {
    highlightElement.scrollTop = target.scrollTop
    highlightElement.scrollLeft = target.scrollLeft
  }
}
</script>

<template>
  <div
    class="wr-code"
    :class="{ 'wr-code--compact': compact, 'wr-code--collapsed': collapsed }"
    :inert="collapsed"
  >
    <pre class="wr-gutter" aria-hidden="true"><code>{{ lineNumbers }}</code></pre>
    <div class="wr-edit">
      <pre class="wr-highlight" aria-hidden="true"><code v-html="highlighted + '\n'"></code></pre>
      <textarea
        :id="id"
        :value="modelValue"
        rows="5"
        :maxlength="maxlength"
        wrap="off"
        :placeholder="placeholder"
        spellcheck="false"
        autocapitalize="off"
        autocomplete="off"
        :aria-label="ariaLabel"
        @input="onInput"
        @scroll="syncScroll"
      />
    </div>
  </div>
</template>
