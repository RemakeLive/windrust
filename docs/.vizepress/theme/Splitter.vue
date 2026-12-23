<script setup lang="ts">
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

function clamp(value: number): number {
  return Math.min(props.max, Math.max(props.min, value))
}

function startDrag(event: PointerEvent) {
  const root = (event.currentTarget as HTMLElement).closest(props.containerSelector) as HTMLElement | null
  if (!root) return
  const rect = root.getBoundingClientRect()
  const stackedVertical = props.orientation === 'vertical'
    && window.matchMedia('(max-width: 720px)').matches
  const move = (moveEvent: PointerEvent) => {
    const pct = props.orientation === 'vertical' && !stackedVertical
      ? (moveEvent.clientX - rect.left) / rect.width * 100
      : (moveEvent.clientY - rect.top) / rect.height * 100
    emit('update:modelValue', clamp(pct))
  }
  const up = () => {
    window.removeEventListener('pointermove', move)
    window.removeEventListener('pointerup', up)
    emit('dragend')
  }
  emit('dragstart')
  window.addEventListener('pointermove', move)
  window.addEventListener('pointerup', up)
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
