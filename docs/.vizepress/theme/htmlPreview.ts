import type { DomDocument, DomElement, DomNode } from 'domq-wasm'

/**
 * Builds the sandboxed preview document for HTML mode.
 *
 * The markup is parsed with domq (a Rust HTML parser compiled to WASM),
 * the generated stylesheet is injected into `<head>` and into every
 * declarative shadow template, and the tree is serialized back to HTML.
 * Parsing the tree (instead of regexes over the source) keeps shadow
 * templates and malformed markup intact. If the WASM module cannot load,
 * falls back to plain string injection over the verbatim source.
 */

type DomqModule = typeof import('domq-wasm')

let domqPromise: Promise<DomqModule> | null = null

function loadDomq(): Promise<DomqModule> {
  domqPromise ??= (async () => {
    const [mod, wasm] = await Promise.all([
      import('domq-wasm'),
      import('domq-wasm/domq_wasm_bg.wasm?url') as Promise<{ default: string }>,
    ])
    await mod.default(wasm.default)
    return mod
  })()
  // A failed load must not poison later attempts.
  domqPromise.catch(() => {
    domqPromise = null
  })
  return domqPromise
}

function styleElement(css: string): DomElement {
  return {
    type: 'element',
    tag: 'style',
    attrs: {},
    children: [{ type: 'text', value: css }],
  }
}

interface FoundElements {
  html?: DomElement
  head?: DomElement
}

function injectStyles(
  node: DomDocument | DomElement,
  css: string,
  found: FoundElements,
): void {
  for (const child of node.children) {
    if (child.type !== 'element') continue
    if (child.tag === 'html') found.html = child
    if (child.tag === 'head') {
      found.head = child
      child.children.unshift(styleElement(css))
    }
    if (child.tag === 'template' && 'shadowrootmode' in child.attrs) {
      child.children.unshift(styleElement(css))
    }
    injectStyles(child, css, found)
  }
}

const VOID_ELEMENTS = new Set([
  'area', 'base', 'br', 'col', 'embed', 'hr', 'img', 'input', 'link',
  'meta', 'source', 'track', 'wbr',
])

function escapeText(text: string): string {
  return text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
}

function escapeAttribute(value: string): string {
  return value.replace(/&/g, '&amp;').replace(/"/g, '&quot;')
}

function serializeNode(node: DomNode | DomDocument): string {
  if (node.type === 'document') return node.children.map(serializeNode).join('')
  if (node.type === 'doctype') return `<!DOCTYPE ${node.value}>`
  if (node.type === 'text') return escapeText(node.value)
  if (node.type === 'comment') return `<!--${node.value}-->`
  const attrs = Object.entries(node.attrs ?? {})
    .map(([name, value]) => ` ${name}="${escapeAttribute(value)}"`)
    .join('')
  if (VOID_ELEMENTS.has(node.tag)) return `<${node.tag}${attrs}>`
  const rawText = node.tag === 'style' || node.tag === 'script'
  const inner = node.children
    .map(child => (rawText && child.type === 'text' ? child.value : serializeNode(child)))
    .join('')
  return `<${node.tag}${attrs}>${inner}</${node.tag}>`
}

/// String-injection fallback used when the WASM parser is unavailable.
function fallbackPreview(source: string, css: string, isDocument: boolean): string {
  const style = `<style>${css}</style>`
  const withShadowStyles = source.replace(/<template\b[^>]*>/gi, tag =>
    /shadowrootmode/i.test(tag) ? tag + style : tag,
  )
  if (isDocument) {
    const withHead = withShadowStyles.replace(/<head\b[^>]*>/i, tag => tag + style)
    if (withHead !== withShadowStyles) return withHead
    const withDoctype = withShadowStyles.replace(/^(\s*<!doctype[^>]*>)/i, `$1${style}`)
    return withDoctype !== withShadowStyles ? withDoctype : style + withShadowStyles
  }
  return `<!doctype html><html><head><meta charset="utf-8">${style}</head><body>${withShadowStyles}</body></html>`
}

export async function buildPreviewHtml(
  source: string,
  generatedCss: string,
  isDocument: boolean,
): Promise<string> {
  if (!generatedCss) return ''
  try {
    const domq = await loadDomq()
    const tree = domq.parse(source)
    const found: FoundElements = {}
    injectStyles(tree, generatedCss, found)
    if (!found.html) {
      const body = serializeNode(tree)
      return `<!doctype html><html><head><meta charset="utf-8"><style>${generatedCss}</style></head><body>${body}</body></html>`
    }
    if (!found.head) {
      found.html.children.unshift({
        type: 'element',
        tag: 'head',
        attrs: {},
        children: [styleElement(generatedCss)],
      })
    }
    return serializeNode(tree)
  } catch {
    return fallbackPreview(source, generatedCss, isDocument)
  }
}
