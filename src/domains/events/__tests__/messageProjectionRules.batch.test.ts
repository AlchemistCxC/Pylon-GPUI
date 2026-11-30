import { describe, expect, it } from 'vitest'
import { createCanonicalEvent, type CanonicalConversationEvent } from '../eventSchema.ts'
import { projectCanonicalMessages, reduceCanonicalMessageEvent, type MessageProjectionState } from '../messageProjectionRules.ts'

const options = { timeFormatter: () => '12:00:00', toolInputSummary: (title: string) => title }
function frame(
  sequence: number, eventType: CanonicalConversationEvent['eventType'],
  typedPayload: Record<string, unknown>, identity?: CanonicalConversationEvent['identity'],
) {
  return createCanonicalEvent({
    owner: { profileId: 'p', agentId: 'agent', localSessionId: 's' },
    sequence, eventType, typedPayload, identity, clientGeneration: 1,
    occurredAt: '2026-11-30T04:00:00Z', rawPayload: {}, payloadVersion: 1,
  })
}

describe('canonical message replay', () => {
  it('matches every single-frame prefix with interleaved chunks, concurrent tools and late starts', () => {
    const a = { toolCallId: 'a' }
    const b = { toolCallId: 'b' }
    const early = { toolCallId: 'early' }
    const events = [
      frame(1, 'user.message', { text: 'go' }),
      frame(2, 'assistant.thinking.delta.batch', { text: 'think' }),
      frame(3, 'assistant.text.delta', { text: 'one' }, { messageId: 'first' }),
      frame(4, 'assistant.text.delta.batch', { text: ' two' }, { messageId: 'rotated' }),
      frame(5, 'tool.call.started', { tool: { title: 'A' } }, a),
      frame(6, 'tool.call.started', { tool: { title: 'B' } }, b),
      frame(7, 'tool.call.updated', { tool: { rawOutput: 'partial' } }, b),
      frame(8, 'tool.call.failed', { tool: { status: 'failed', rawOutput: { message: 'done' } } }, early),
      frame(9, 'tool.call.started', { tool: { title: 'early' } }, early),
      frame(10, 'user.message', { text: 'next' }),
      frame(11, 'tool.call.started', { tool: { title: 'A again' } }, a),
      frame(12, 'turn.failed', {}),
      frame(13, 'unknown', {}),
    ]
    const before = JSON.stringify(events)
    let state: MessageProjectionState = { messages: [], sequence: 0 }
    for (let i = 0; i < events.length; i++) {
      state = reduceCanonicalMessageEvent(state, events[i]!, options)
      expect(projectCanonicalMessages(events.slice(0, i + 1), options)).toEqual(state.messages)
    }
    expect(JSON.stringify(events)).toBe(before)
    expect(state.messages.map(m => m.id)).toEqual(['user-1', 'thought-2', 'msg-3', 'tool-a', 'tool-b', 'tool-early', 'user-4'])
    expect(state.messages[2]).toMatchObject({ content: 'one two', externalIdentity: { messageId: 'rotated' } })
    expect(state.messages[3]).toMatchObject({ running: false, toolStatus: 'completed', toolName: 'A again' })
    expect(state.messages[5]).toMatchObject({ running: false, toolStatus: 'failed', toolName: 'early' })
  })

  it('updates all matching ids in an externally supplied snapshot and keeps older rows intact', () => {
    const id = { toolCallId: 'old' }
    const tool = projectCanonicalMessages([frame(1, 'tool.call.started', { tool: { title: 'X' } }, id)], options)[0]!
    const state = { sequence: 8, messages: [Object.freeze(tool), Object.freeze({ ...tool, toolKind: 'second' })] }
    Object.freeze(state.messages)
    Object.freeze(state)
    const next = reduceCanonicalMessageEvent(state, frame(2, 'tool.call.completed', { tool: { rawOutput: 'ok' } }, id), options)
    expect(next.sequence).toBe(8)
    expect(next.messages.map(row => row.toolOutput)).toEqual(['ok', 'ok'])
    expect(next.messages[1]?.toolKind).toBe('second')
    expect(state.messages.every(row => row.running && row.toolOutput === undefined)).toBe(true)
    expect(reduceCanonicalMessageEvent(state, frame(3, 'unknown', {}), options)).toBe(state)
  })
})
