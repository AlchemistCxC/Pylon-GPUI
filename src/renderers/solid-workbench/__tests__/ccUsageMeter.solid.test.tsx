// @vitest-environment jsdom
import { waitFor } from '@solidjs/testing-library'
import { expect, it } from 'vitest'
import { mountSolidWorkbench } from '../mountSolidWorkbench.solid.tsx'
import { createPreviewWorkbenchServices } from '../preview/previewWorkbenchServices.ts'

it('用量表只在上下文有百分比时出现，超额文本保留真实读数', async () => {
  const services = createPreviewWorkbenchServices()
  const host = document.createElement('div')
  const panel = mountSolidWorkbench({ host, services, input: { sheetId: 'usage', sessionId: 'preview-session', preview: true } })
  try {
    const base = services.runtime.getSnapshot().document!
    let revision = base.revision
    const setUsage = (usage: typeof base.session.usage) => services.runtime.applyDocument({
      ...base, revision: ++revision, session: { ...base.session, usage },
    })
    const meter = () => host.querySelector<HTMLMeterElement>('[data-widget-id="tokens"] meter')
    setUsage({ contextUsed: 3, contextLimit: 4 })
    await waitFor(() => expect(meter()?.value).toBe(75))
    setUsage({ contextPercent: 0 })
    await waitFor(() => expect(meter()?.value).toBe(0))
    setUsage({ contextPercent: 110 })
    await waitFor(() => expect(meter()?.value).toBe(100))
    expect(host.querySelector('.cc-usage-percent')?.textContent).toBe('110.0%')
    setUsage({ inputTokens: 8 })
    await waitFor(() => expect(meter()).toBeNull())
    expect(host.querySelector('.cc-usage-percent')?.textContent).toBe('—')
  } finally {
    panel.destroy()
    services.destroy()
  }
})
