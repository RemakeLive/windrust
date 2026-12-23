<script setup lang="ts">
import { computed, ref } from 'vue'
import CodeEditor from './CodeEditor.vue'
import PreviewPane from './PreviewPane.vue'
import Splitter from './Splitter.vue'

const props = defineProps<{
  html: string
  highlightedSource: string
  highlightedCss: string
  previewDoc: string
  status: string
  copyLabel: string
  copyDisabled: boolean
  pending: boolean
}>()

const emit = defineEmits<{
  'update:html': [value: string]
  copy: []
}>()

const dialog = ref<HTMLDialogElement | null>(null)
const split = ref(50)
const previewSplit = ref(55)
const previewOpen = ref(true)
const dragging = ref(false)

const splitStyle = computed(() => `--wr-split: ${split.value}%`)
const previewStyle = computed(() =>
  `--wr-preview-split: ${previewOpen.value ? previewSplit.value + '%' : 'auto'}`
)

function open() {
  dialog.value?.showModal()
}

function close() {
  dialog.value?.close()
}

function onBackdropClick(event: MouseEvent) {
  if (event.target === dialog.value) dialog.value?.close()
}

defineExpose({ open, close })
</script>

<template>
  <dialog ref="dialog" class="wr-modal" aria-label="HTML editor" @click="onBackdropClick">
    <div class="wr-modal-card">
      <div class="wr-filebar wr-modal-head">
        <span class="wr-filename">
          <svg viewBox="0 0 16 16" width="13" height="13" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
            <path d="M6 4L2.5 8 6 12M10 4l3.5 4L10 12"/>
          </svg>index.html
        </span>
        <div class="wr-modal-actions">
          <span class="wr-modal-status" role="status">{{ status }}</span>
          <button class="wr-copy" type="button" :disabled="copyDisabled" @click="emit('copy')">
            <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" aria-hidden="true">
              <rect x="5" y="5" width="9" height="9" rx="2"/><path d="M10 3V2H3a1 1 0 0 0-1 1v7h1"/>
            </svg>{{ copyLabel }}
          </button>
          <button class="wr-modal-close" type="button" aria-label="Close editor" @click="close">
            <svg viewBox="0 0 16 16" width="15" height="15" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true">
              <path d="M4 4l8 8M12 4l-8 8"/>
            </svg>
          </button>
        </div>
      </div>
      <div
        class="wr-modal-body"
        :class="{ 'wr-no-transition': dragging }"
        :style="splitStyle"
      >
        <div class="wr-modal-source">
          <CodeEditor
            :model-value="props.html"
            :highlighted="props.highlightedSource"
            id="wr-html-modal"
            aria-label="HTML source"
            @update:model-value="emit('update:html', $event)"
          />
        </div>
        <Splitter
          orientation="vertical"
          container-selector=".wr-modal-body"
          label="Resize panels"
          :min="20"
          :max="80"
          v-model="split"
          @dragstart="dragging = true"
          @dragend="dragging = false"
        />
        <div
          class="wr-modal-right"
          :class="{ 'wr-no-transition': dragging }"
          :style="previewStyle"
        >
          <PreviewPane v-model:open="previewOpen" :srcdoc="props.previewDoc" />
          <Splitter
            orientation="horizontal"
            container-selector=".wr-modal-right"
            label="Resize preview"
            :min="15"
            :max="85"
            v-model="previewSplit"
            :class="{ 'wr-no-transition': dragging }"
            @dragstart="dragging = true"
            @dragend="dragging = false"
          />
          <div class="wr-css-pane">
            <pre :aria-busy="props.pending" tabindex="0" aria-label="Generated CSS"><code v-html="props.highlightedCss"></code></pre>
          </div>
        </div>
      </div>
    </div>
  </dialog>
</template>
