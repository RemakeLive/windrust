<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'

const props = defineProps<{
  orientation: 'vertical' | 'horizontal'
  modelValue: number
  min: number
  max: number
  label: string
  containerSelector: string
}>()

const emit = defineEmits<{
  'update:modelValue': [value: number]
  dragstart: []
  dragend: []
}>()

// Below the stacking breakpoint a vertical splitter renders as a horizontal
// divider, so aria-orientation must follow the displayed axis, not the prop.
const stacked = ref(false)
let mediaQuery: MediaQueryList | undefined
function syncStacked() {
  stacked.value = mediaQuery?.matches ?? false
}
onMounted(() => {
  mediaQuery = window.matchMedia('(max-width: 720px)')
  syncStacked()
  mediaQuery.addEventListener('change', syncStacked)
})
onBeforeUnmount(() => {
  mediaQuery?.removeEventListener('change', syncStacked)
})
const orientationAttr = computed(() =>
  props.orientation === 'vertical' && !stacked.value ? 'vertical' : 'horizontal',
)

function clamp(value: number): number {
  return Math.min(props.max, Math.max(props.min, value))
}

function startDrag(event: PointerEvent) {
  const target = event.currentTarget as HTMLElement
  const root = target.closest(props.containerSelector) as HTMLElement | null
  if (!root) return
  const rect = root.getBoundingClientRect()
  const stackedVertical = props.orientation === 'vertical' && stacked.value
  // Capture the pointer so move/up keep arriving at this element even when
  // the drag crosses the preview iframe; without capture the iframe's
  // browsing context swallows them and the drag stalls (and never ends).
  let captured = false
  try {
    target.setPointerCapture(event.pointerId)
    captured = true
  } catch {
    // Synthetic events may carry no active pointer; fall back to window.
  }
  const listenTarget: EventTarget = captured ? target : window
  const move = (moveEvent: PointerEvent) => {
    const pct = props.orientation === 'vertical' && !stackedVertical
      ? (moveEvent.clientX - rect.left) / rect.width * 100
      : (moveEvent.clientY - rect.top) / rect.height * 100
    emit('update:modelValue', clamp(pct))
  }
  const up = () => {
    listenTarget.removeEventListener('pointermove', move)
    listenTarget.removeEventListener('pointerup', up)
    listenTarget.removeEventListener('pointercancel', up)
    if (captured && target.hasPointerCapture(event.pointerId)) {
      target.releasePointerCapture(event.pointerId)
    }
    emit('dragend')
  }
  emit('dragstart')
  listenTarget.addEventListener('pointermove', move)
  listenTarget.addEventListener('pointerup', up)
  listenTarget.addEventListener('pointercancel', up)
  event.preventDefault()
}

function onKey(event: KeyboardEvent) {
  if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
    emit('update:modelValue', clamp(props.modelValue - 2))
  } else if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
    emit('update:modelValue', clamp(props.modelValue + 2))
  } else {
    return
  }
  event.preventDefault()
}
</script>

<template>
  <div
    class="wr-splitter"
    :class="{ 'wr-splitter--row': orientation === 'horizontal' }"
    role="separator"
    :aria-orientation="orientationAttr"
    tabindex="0"
    :aria-label="label"
    :aria-valuemin="min"
    :aria-valuemax="max"
    :aria-valuenow="Math.round(modelValue)"
    :aria-valuetext="`${Math.round(modelValue)}% ${label}`"
    @pointerdown="startDrag"
    @keydown="onKey"
  />
</template>
