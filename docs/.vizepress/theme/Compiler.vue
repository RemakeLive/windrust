<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import CodeEditor from './CodeEditor.vue'
import EditorModal from './EditorModal.vue'
import type { WasmCompiler } from '@windrust/wasm'
// @ts-ignore prismjs ships without TypeScript types
import Prism from 'prismjs'
// @ts-ignore prismjs ships without TypeScript types
import 'prismjs/components/prism-markup'
// @ts-ignore prismjs ships without TypeScript types
import 'prismjs/components/prism-clike'
// @ts-ignore prismjs ships without TypeScript types
import 'prismjs/components/prism-css'

type Mode = 'classes' | 'html'

const MAX_HTML_CHARS = 100_000

// The native preset only ships a minimal palette; extend it with the full
// slate/indigo/emerald scales and common steps so everyday Tailwind markup
// compiles in the playground as users expect.
const PLAYGROUND_CONFIG = `@theme {
  --color-slate-50: #f8fafc;
  --color-slate-100: #f1f5f9;
  --color-slate-200: #e2e8f0;
  --color-slate-300: #cbd5e1;
  --color-slate-400: #94a3b8;
  --color-slate-500: #64748b;
  --color-slate-600: #475569;
  --color-slate-700: #334155;
  --color-slate-800: #1e293b;
  --color-slate-900: #0f172a;
  --color-slate-950: #020617;
  --color-indigo-50: #eef2ff;
  --color-indigo-100: #e0e7ff;
  --color-indigo-200: #c7d2fe;
  --color-indigo-300: #a5b4fc;
  --color-indigo-400: #818cf8;
  --color-indigo-600: #4f46e5;
  --color-indigo-700: #4338ca;
  --color-indigo-800: #3730a3;
  --color-indigo-900: #312e81;
  --color-indigo-950: #1e1b4b;
  --color-emerald-50: #ecfdf5;
  --color-emerald-100: #d1fae5;
  --color-emerald-200: #a7f3d0;
  --color-emerald-300: #6ee7b7;
  --color-emerald-400: #34d399;
  --color-emerald-600: #059669;
  --color-emerald-700: #047857;
  --color-emerald-800: #065f46;
  --color-emerald-900: #064e3b;
  --color-emerald-950: #022c22;
  --color-gray-200: #e5e7eb;
  --color-gray-300: #d1d5db;
  --color-gray-400: #9ca3af;
  --color-gray-600: #4b5563;
  --color-gray-700: #374151;
  --color-gray-800: #1f2937;
  --radius-xl: 0.75rem;
  --radius-2xl: 1rem;
}`

const classPresets = [
  ['Layout', 'flex gap-4 p-4'],
  ['Responsive', 'grid md:grid-cols-3 gap-4'],
  ['Hover', 'text-red-500 hover:font-bold']
]
const htmlPresets: Array<[string, string]> = [
  ['Card', `<article class="max-w-sm rounded-lg border border-gray-500 bg-white p-6 shadow-sm">
  <h2 class="text-xl font-bold text-gray-900">Card</h2>
  <p class="mt-2 text-sm text-gray-500">HTML is parsed in your browser.</p>
  <button class="mt-4 rounded-lg bg-red-500 px-4 py-2 font-bold text-white hover:bg-red-600">Continue</button>
</article>`],
  ['Toolbar', `<div class="flex items-center gap-4 p-4">
  <span class="text-red-500 hover:font-bold">WindRust</span>
  <button class="rounded-lg px-4 py-2">Docs</button>
</div>`],
  ['Document', `<!doctype html>
<html lang="en">
  <body class="p-4">
    <h1 class="text-red-500 hover:font-bold">Full document</h1>
  </body>
</html>`]
]
const mode = ref<Mode>('classes')
const input = ref(classPresets[0][1])
const htmlInput = ref(htmlPresets[0][1])
const modal = ref<InstanceType<typeof EditorModal> | null>(null)
const showCss = ref(false)
const css = ref('')
const previewDoc = ref('')
const pending = ref(false)
const notices = ref<string[]>([])
const status = ref('Loading compiler…')
const copyLabel = ref('Copy CSS')
let compiler: WasmCompiler | undefined
let active = true
let resetCopy: ReturnType<typeof setTimeout>
let timer: ReturnType<typeof setTimeout>
let parsedIsDocument = false

function escapeText(text: string): string {
  return text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
}

/// Syntax-highlights code with Prism. Prism escapes token content, so the
/// result is safe to bind with v-html; fall back to plain escaped text.
function highlight(code: string, language: 'markup' | 'css'): string {
  const prism = Prism as unknown as {
    languages: Record<string, unknown>
    highlight: (value: string, grammar: never, language: string) => string
  }
  const grammar = prism.languages[language]
  return grammar ? prism.highlight(code, grammar as never, language) : escapeText(code)
}

const highlightedSource = computed(() =>
  // Prism stays responsive on huge pastes by falling back to plain text.
  htmlInput.value.length > 50_000 ? escapeText(htmlInput.value) : highlight(htmlInput.value, 'markup')
)
const highlightedCss = computed(() => highlight(css.value, 'css'))

/// Collects class tokens under a node, descending into template contents
/// and shadow roots, which querySelectorAll alone does not pierce.
function collectTokens(root: ParentNode, seen: Set<string>, tokens: string[]): void {
  root.querySelectorAll('[class]').forEach(element => {
    for (const token of (element.getAttribute('class') ?? '').split(/\s+/)) {
      if (token && !seen.has(token)) {
        seen.add(token)
        tokens.push(token)
      }
    }
  })
  root.querySelectorAll('template').forEach(template => {
    if (template.content) collectTokens(template.content, seen, tokens)
  })
  root.querySelectorAll('*').forEach(element => {
    if (element instanceof Element && element.shadowRoot) {
      collectTokens(element.shadowRoot, seen, tokens)
    }
  })
}

/// Parses markup with the browser HTML parser and collects class tokens.
function parseMarkup(source: string): readonly string[] {
  const doc = new DOMParser().parseFromString(source, 'text/html')
  parsedIsDocument = /<!doctype\s+html/i.test(source) || /<html[\s>]/i.test(source)
  const seen = new Set<string>()
  const tokens: string[] = []
  collectTokens(doc, seen, tokens)
  return tokens
}

/// Builds the sandboxed preview document from the current markup verbatim,
/// injecting the generated stylesheet into `<head>` and into every
/// declarative shadow template. Scripts stay inert under `sandbox=""`.
function buildPreview(generatedCss: string): string {
  if (!generatedCss) return ''
  const style = `<style>${generatedCss}</style>`
  const withShadowStyles = htmlInput.value.replace(/<template\b[^>]*>/gi, tag =>
    /shadowrootmode/i.test(tag) ? tag + style : tag
  )
  if (parsedIsDocument) {
    const withHead = withShadowStyles.replace(/<head\b[^>]*>/i, tag => tag + style)
    if (withHead !== withShadowStyles) return withHead
    const withDoctype = withShadowStyles.replace(/^(\s*<!doctype[^>]*>)/i, `$1${style}`)
    return withDoctype !== withShadowStyles ? withDoctype : style + withShadowStyles
  }
  return `<!doctype html><html><head><meta charset="utf-8">${style}</head><body>${withShadowStyles}</body></html>`
}

function compile() {
  if (!compiler) return
  pending.value = false
  css.value = ''
  previewDoc.value = ''
  notices.value = []
  copyLabel.value = 'Copy CSS'
  let tokens: readonly string[]
  let tokenLimit: number
  if (mode.value === 'html') {
    if (htmlInput.value.length > MAX_HTML_CHARS) {
      status.value = `HTML is too large (max ${MAX_HTML_CHARS} characters)`
      return
    }
    tokens = parseMarkup(htmlInput.value)
    tokenLimit = 2_000
  } else {
    tokens = input.value.trim().split(/\s+/).filter(Boolean)
    tokenLimit = 40
  }
  if (tokens.length > tokenLimit) {
    status.value = `Use at most ${tokenLimit} classes`
    return
  }
  try {
    // The binding accepts byte spans. Normalize separators before computing offsets.
    let offset = 0
    const encoder = new TextEncoder()
    const candidates = tokens.map(raw => {
      const start = offset
      const end = start + encoder.encode(raw).length
      offset = end + 1
      return { raw, start, end }
    })
    compiler.updateSourceWithCandidates('playground', tokens.join(' '), null, candidates)
    const result = compiler.build()
    css.value = result.css
    if (mode.value === 'html') previewDoc.value = buildPreview(result.css)
    const count = result.stats.rulesGenerated
    status.value = tokens.length
      ? count + (count === 1 ? ' rule' : ' rules')
      : mode.value === 'html' ? 'No classes in HTML' : 'Enter a class'
    const unique = [...new Set(tokens)]
    for (const token of unique.slice(0, 256)) {
      const { diagnostics } = JSON.parse(compiler.validate(token))
      for (const issue of diagnostics) notices.value.push(token + ' — ' + issue.message)
    }
    if (unique.length > 256) {
      notices.value.push(`+${unique.length - 256} more classes not validated`)
    }
  } catch (error) {
    status.value = 'Compilation failed'
    notices.value = [String(error)]
  }
}

watch([input, htmlInput, mode], () => {
  pending.value = true
  clearTimeout(timer)
  timer = setTimeout(compile, 100)
})

onMounted(async () => {
  try {
    const { createBundledWasmCompiler } = await import('@windrust/wasm')
    const instance = await createBundledWasmCompiler({ pretty: true, config: PLAYGROUND_CONFIG })
    if (!active) return instance.free()
    compiler = instance
    compile()
  } catch {
    status.value = 'Compiler unavailable'
    notices.value = ['Reload to retry, or follow the CLI quickstart to compile locally.']
  }
})
onUnmounted(() => {
  active = false
  clearTimeout(timer)
  clearTimeout(resetCopy)
  compiler?.free()
})

function openEditor() {
  modal.value?.open()
}

function setMode(next: Mode) {
  mode.value = next
}

function applyPreset(sample: string) {
  if (mode.value === 'classes') input.value = sample
  else htmlInput.value = sample
}

function isActivePreset(sample: string) {
  return (mode.value === 'classes' ? input.value : htmlInput.value) === sample
}

async function copy() {
  if (pending.value || !css.value) return
  try {
    await navigator.clipboard.writeText(css.value)
    copyLabel.value = 'Copied'
  } catch {
    copyLabel.value = 'Select CSS to copy'
  }
  clearTimeout(resetCopy)
  resetCopy = setTimeout(() => { copyLabel.value = 'Copy CSS' }, 2000)
}
</script>

<template>
  <section class="wr-editor" aria-label="Interactive WindRust compiler">
    <div class="wr-editor-bar">
      <div class="wr-modes" role="group" aria-label="Input mode">
        <button type="button" :aria-pressed="mode === 'classes'" @click="setMode('classes')">
          <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
            <path d="M2.5 2.5h5l6 6-6 6-5-5z"/><circle cx="5.5" cy="5.5" r="1"/>
          </svg>Classes
        </button>
        <button type="button" :aria-pressed="mode === 'html'" @click="setMode('html')">
          <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
            <path d="M6 4L2.5 8 6 12M10 4l3.5 4L10 12"/>
          </svg>HTML
        </button>
      </div>
      <div class="wr-samples">
        <button v-for="[name, sample] in (mode === 'classes' ? classPresets : htmlPresets)" :key="name" type="button"
          :aria-pressed="isActivePreset(sample)" @click="applyPreset(sample)">{{ name }}</button>
      </div>
    </div>
    <input v-if="mode === 'classes'" id="wr-classes" v-model="input" maxlength="512" aria-label="Classes" placeholder="Try flex p-4"
      spellcheck="false" autocapitalize="off" autocomplete="off" />
    <template v-if="mode === 'html'">
      <CodeEditor
        compact
        :collapsed="showCss"
        id="wr-html"
        v-model="htmlInput"
        :highlighted="highlightedSource"
        aria-label="HTML source"
        placeholder="<div class=&quot;flex p-4&quot;>…"
      />
      <div class="wr-compact-css" :class="{ 'wr-compact-css--open': showCss }" :inert="!showCss">
        <div class="wr-compact-css-inner">
          <div class="wr-css-head">
            <span>CSS</span>
            <button class="wr-copy" type="button" :disabled="pending || !css" @click="copy">
              <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" aria-hidden="true">
                <rect x="5" y="5" width="9" height="9" rx="2"/><path d="M10 3V2H3a1 1 0 0 0-1 1v7h1"/>
              </svg>{{ copyLabel }}
            </button>
          </div>
          <pre :aria-busy="pending" tabindex="0" aria-label="Generated CSS"><code v-html="highlightedCss"></code></pre>
        </div>
      </div>
    </template>
    <template v-else>
      <div class="wr-editor-bar">
        <span>CSS output</span>
        <button class="wr-copy" type="button" :disabled="pending || !css" @click="copy">
          <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" aria-hidden="true">
            <rect x="5" y="5" width="9" height="9" rx="2"/><path d="M10 3V2H3a1 1 0 0 0-1 1v7h1"/>
          </svg>{{ copyLabel }}
        </button>
      </div>
      <pre :aria-busy="pending" tabindex="0" aria-label="Generated CSS"><code v-html="highlightedCss"></code></pre>
    </template>
    <div v-if="notices.length" class="wr-notices" tabindex="0" aria-live="polite">
      <div v-for="notice in notices" :key="notice">{{ notice }}</div>
    </div>
    <div class="wr-editor-bar wr-editor-foot">
      <button
        v-if="mode === 'html'"
        class="wr-css-toggle"
        type="button"
        :aria-expanded="showCss"
        @click="showCss = !showCss"
      >
        <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
          <path d="M6.5 2C5.2 2 4.5 2.8 4.5 4.2v1.3c0 .8-.5 1.3-1.2 1.5.7.2 1.2.7 1.2 1.5v1.3c0 1.4.7 2.2 2 2.2M9.5 2c1.3 0 2 .8 2 2.2v1.3c0 .8.5 1.3 1.2 1.5-.7.2-1.2.7-1.2 1.5v1.3c0 1.4-.7 2.2-2 2.2"/>
        </svg>CSS
        <svg
          class="wr-chevron"
          :class="{ 'wr-chevron--closed': !showCss }"
          viewBox="0 0 16 16"
          width="13"
          height="13"
          fill="none"
          stroke="currentColor"
          stroke-width="1.5"
          aria-hidden="true"
        >
          <path d="M4 6.5L8 10.5L12 6.5"/>
        </svg>
      </button>
      <div class="wr-foot-right">
        <span role="status">{{ status }}</span>
        <button v-if="mode === 'html'" class="wr-open" type="button" @click="openEditor()">
          <svg viewBox="0 0 16 16" width="13" height="13" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
            <path d="M9.5 2H14v4.5M14 2L9.8 6.2M6.5 14H2V9.5M2 14l4.2-4.2"/>
          </svg>Open editor
        </button>
      </div>
    </div>
    <EditorModal
      v-if="mode === 'html'"
      ref="modal"
      v-model:html="htmlInput"
      :highlighted-source="highlightedSource"
      :highlighted-css="highlightedCss"
      :preview-doc="previewDoc"
      :status="status"
      :copy-label="copyLabel"
      :copy-disabled="pending || !css"
      :pending="pending"
      @copy="copy"
    />
  </section>
</template>


