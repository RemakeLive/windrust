<script setup lang="ts">
import { withBase } from '@remakelive/vizepress'
import Compiler from './Compiler.vue'
import docsPackage from '../../package.json'

const releaseAsset = new URL(docsPackage.devDependencies['@windrust/wasm'])
const releaseTag = releaseAsset.pathname.split('/').at(-2)
const releasePage = new URL(`../../tag/${releaseTag}`, releaseAsset).href

const paths = [
  {
    title: 'Write styles', icon: 'M8 5 2 12l6 7m8-14 6 7-6 7M14 3l-4 18',
    links: [['Utilities', 'UTILITIES'], ['Variants', 'VARIANTS'], ['Recipes', 'RECIPES'], ['Theme configuration', 'CONFIGURATION']]
  },
  {
    title: 'Connect a project', icon: 'M9 3v6m6-6v6M5 9h14m-12 0v4a5 5 0 0 0 10 0V9m-5 9v3',
    links: [['Vite and Vue', 'VITE'], ['Node.js', 'NODE'], ['Bun', 'BUN'], ['WebAssembly', 'WASM']]
  },
  {
    title: 'Use the compiler', icon: 'M3 4h18v16H3zM7 9l3 3-3 3m6 0h4',
    links: [['Command line', 'CLI'], ['Rust API', 'RUST'], ['Source extraction', 'EXTRACTION'], ['Troubleshooting', 'TROUBLESHOOTING']]
  }
]
</script>

<template>
  <main class="wr-home">
    <div class="wr-hero">
      <svg class="wr-wind" viewBox="0 0 1200 500" fill="none" aria-hidden="true">
        <path v-for="i in 28" :key="i" :d="`M0 ${400+i*3} C 340 ${420-i*6}, 330 ${100+i*17}, 620 ${170+i*8} S 860 ${470-i*17}, 1200 ${36+i*7}`" />
      </svg>
      <div class="wr-intro">
        <a class="wr-version" :href="releasePage">
          <span>{{ releaseTag }}</span> Release notes ↗
        </a>
        <h1>Utility CSS,<br><em>compiled in Rust.</em></h1>
        <p>Turn class names into deterministic CSS. Start with a single HTML file or bring WindRust into your existing build.</p>
        <div class="wr-actions">
          <a :href="withBase('/GETTING_STARTED.html')">Get started <span aria-hidden="true">→</span></a>
          <a :href="withBase('/REFERENCE.html')">Browse reference</a>
        </div>
      </div>
      <Compiler />
    </div>
    <div class="wr-paths">
      <section v-for="path in paths" :key="path.title">
        <h2><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path :d="path.icon" /></svg>{{ path.title }}</h2>
        <a v-for="[label, id] in path.links" :key="id" :href="withBase('/' + id + '.html')">{{ label }} <span aria-hidden="true">→</span></a>
      </section>
    </div>
  </main>
</template>
