// @vitest-environment jsdom
import { cleanup, render } from '@solidjs/testing-library'
import { createSignal } from 'solid-js'
import { afterEach, expect, it, vi } from 'vitest'
import { MarkdownContent } from '../MarkdownContent.solid.tsx'

const scanned = vi.hoisted(() => ({ units: 0 }))
vi.mock('../../../../infrastructure/compute/streamingCompute.ts', async importOriginal => {
  const engine = await importOriginal<typeof import('../../../../infrastructure/compute/streamingCompute.ts')>()
  return { ...engine, splitStreamingMarkdownBlockEnds(text: string) {
    scanned.units += text.length
    return engine.splitStreamingMarkdownBlockEnds(text)
  } }
})
afterEach(cleanup)

it('keeps confirmed paragraphs out of subsequent streaming splits and restarts on replacement', () => {
  const prefix = Array.from({ length: 300 }, (_, index) => `段落 ${index} 🐳 ${'正文'.repeat(40)}\r\n\r\n`).join('')
  const [text, setText] = createSignal(prefix + '末')
  const view = render(() => <MarkdownContent text={text()} streaming typewriter={false} settleMotion={false} />)
  const first = view.container.querySelector('.term-plain-text')
  const start = performance.now()
  const initial = scanned.units
  for (let index = 0; index < 120; index++) setText(value => value + '字')
  const scannedAfterMount = scanned.units - initial
  if (process.env.PYLON_DISPLAY_PERF) console.info({ prefixUnits: prefix.length, publications: 120, scannedAfterMount, elapsedMs: performance.now() - start })
  expect(view.container.querySelector('.term-plain-text')).toBe(first)
  expect(view.container.textContent).toContain('末' + '字'.repeat(120))
  expect(scannedAfterMount).toBeLessThan(10_000)
  setText('替换\r\n\r\n第三段')
  expect(view.container.textContent).toBe('替换第三段')
})
