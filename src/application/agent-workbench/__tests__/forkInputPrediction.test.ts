import { afterEach, describe, expect, it, vi } from 'vitest'
import { createForkInputPrediction } from '../forkInputPrediction.ts'
import { createSessionClient } from '../../../infrastructure/acp/sessionClient.ts'
import { DEFAULT_INPUT_PREDICTION_SETTINGS } from '../../../domains/inputPrediction/inputPredictionSettings.ts'
import { updateCachedInputPredictionSettings } from '../../../domains/inputPrediction/inputPredictionSettingsCache.ts'

const owner = { id: 'local-a', source: 'wire-a', agentId: 'agent-a' }
const request = (controller: AbortController) => ({
  sessionId: owner.id, draft: '', history: [], signal: controller.signal,
})

afterEach(() => updateCachedInputPredictionSettings(null))

describe('fork prediction client', () => {
  it('uses the active owner and prediction settings for one raw request', async () => {
    updateCachedInputPredictionSettings({ ...DEFAULT_INPUT_PREDICTION_SETTINGS, systemPrompt: 'complete', timeoutMs: 3000 })
    const invoke = vi.fn(async () => 'next message')
    const provider = createForkInputPrediction(createSessionClient({ invoke }), () => owner)
    await expect(provider.predict(request(new AbortController()))).resolves.toBe('next message')
    expect(invoke.mock.calls).toEqual([['predict_input_on_fork', {
      agentId: owner.agentId, source: owner.source, requestId: expect.any(String), instruction: 'complete', timeoutMs: 3000,
    }]])
  })

  it('skips missing or mismatched bindings and already aborted work', async () => {
    const invoke = vi.fn()
    for (const current of [null, { ...owner, id: 'local-b' }]) {
      const provider = createForkInputPrediction(createSessionClient({ invoke }), () => current)
      await expect(provider.predict(request(new AbortController()))).resolves.toBeNull()
    }
    const stopped = new AbortController()
    stopped.abort()
    await createForkInputPrediction(createSessionClient({ invoke }), () => owner).predict(request(stopped))
    expect(invoke).not.toHaveBeenCalled()
  })

  it('cancels the originating request once and discards a late response after rebinding', async () => {
    let finish!: (value: string) => void
    const pending = new Promise<string>(resolve => { finish = resolve })
    const invoke = vi.fn((cmd: string, _payload?: unknown) => cmd === 'predict_input_on_fork' ? pending : Promise.resolve(null))
    let binding = owner
    const provider = createForkInputPrediction(createSessionClient({ invoke }), () => binding)
    const stopped = new AbortController()
    const prediction = provider.predict(request(stopped))
    binding = { ...owner, source: 'wire-b', agentId: 'agent-b' }
    stopped.abort()
    finish('stale')
    await expect(prediction).resolves.toBeNull()
    expect(invoke.mock.calls).toEqual([
      ['predict_input_on_fork', expect.objectContaining({ agentId: 'agent-a', requestId: expect.any(String) })],
      ['cancel_input_prediction', { agentId: 'agent-a', requestId: (invoke.mock.calls[0]![1] as { requestId: string }).requestId }],
    ])
  })
})
