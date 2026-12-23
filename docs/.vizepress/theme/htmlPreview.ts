import type { DomDocument, DomElement, DomNode } from 'domq-wasm'

/**
 * Builds the sandboxed preview document for HTML mode.
 *
 * The markup is parsed with domq (a Rust HTML parser compiled to WASM),
 * the generated stylesheet is injected into `<head>` and into every
 * declarative shadow template, and the tree is serialized back to HTML.
 * Parsing the tree (instead of regexes over the source) keeps shadow
 * templates and malformed markup intact. If the WASM module cannot load,
 * falls back to the same transform over a DOMParser document.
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

/// Elements whose text children are raw text: entities are not parsed in
/// the source, so they must not be escaped on serialization either.
const RAW_TEXT_ELEMENTS = new Set([
  'script', 'style', 'xmp', 'iframe', 'noembed', 'noframes', 'plaintext',
])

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
  const rawText = RAW_TEXT_ELEMENTS.has(node.tag)
  const first = node.children[0]
  // The HTML parser drops a newline right after <pre>, <textarea> and
  // <listing>; doubling a leading one keeps the source's first blank line.
  const lead =
    (node.tag === 'pre' || node.tag === 'textarea' || node.tag === 'listing')
    && first?.type === 'text' && first.value.startsWith('\n') ? '\n' : ''
  const inner = lead + node.children
    .map(child => (rawText && child.type === 'text' ? child.value : serializeNode(child)))
    .join('')
  return `<${node.tag}${attrs}>${inner}</${node.tag}>`
}

/// Structured DOM fallback used when the WASM parser is unavailable.
/// DOMParser handles quoted attributes and template contents correctly,
/// unlike string injection over the source.
function fallbackPreview(source: string, css: string): string {
  try {
    const doc = new DOMParser().parseFromString(source, 'text/html')
    const makeStyle = () => {
      const element = doc.createElement('style')
      element.textContent = css
      return element
    }
    // querySelectorAll does not descend into a template's separate content
    // fragment, so nested shadow templates need an explicit recursive walk.
    const injectShadowStyles = (root: ParentNode): void => {
      root.querySelectorAll('template').forEach(template => {
        if (template.hasAttribute('shadowrootmode')) {
          template.content.prepend(makeStyle())
        }
        injectShadowStyles(template.content)
      })
    }
    injectShadowStyles(doc)
    ;(doc.head ?? doc.documentElement).prepend(makeStyle())
    return `<!doctype html>\n${doc.documentElement.outerHTML}`
  } catch {
    return ''
  }
}

export async function buildPreviewHtml(
  source: string,
  generatedCss: string,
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
    return fallbackPreview(source, generatedCss)
  }
}
