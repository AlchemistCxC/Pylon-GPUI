/** Binds a speculative fork to its originating sheet, session owner and abort signal. */
import type { InputPredictionProvider } from '../../contracts/prediction.ts'
import { cachedInputPredictionSettings } from '../../domains/inputPrediction/inputPredictionSettingsCache.ts'
import type { SessionClient } from '../../infrastructure/acp/sessionClient.ts'

interface PredictionBinding {
  id: string
  agentId: string
  source: string
}

export function createForkInputPrediction(
  client: Pick<SessionClient, 'predictInputOnFork' | 'cancelInputPrediction'>,
  currentBinding: () => PredictionBinding | null,
): InputPredictionProvider {
  return {
    async predict({ sessionId, signal }) {
      const bound = currentBinding()
      if (!bound || bound.id !== sessionId || signal.aborted) return null
      const { agentId, source } = bound
      const requestId = crypto.randomUUID()
      const { systemPrompt, timeoutMs } = cachedInputPredictionSettings()
      const cancel = () => { void client.cancelInputPrediction({ agentId, requestId }).catch(() => {}) }
      signal.addEventListener('abort', cancel, { once: true })
      try {
        const result = await client.predictInputOnFork({
          agentId, source, requestId, timeoutMs,
          instruction: systemPrompt,
        })
        const current = currentBinding()
        return !signal.aborted && current?.id === sessionId && current.agentId === agentId && current.source === source
          ? result : null
      } finally {
        signal.removeEventListener('abort', cancel)
      }
    },
  }
}
