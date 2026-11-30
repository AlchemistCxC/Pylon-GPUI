import { describe, expect, it } from 'vitest'
import { createWorkbenchEnvelope, type WorkbenchSemanticEvent } from '../events/workbenchEventSchema.ts'
import { createWorkbenchDocument, freezeDeepSnapshot, projectWorkbench, reduceWorkbenchEvent, type WorkbenchDocument } from '../workbenchProjector.ts'

const session = 'archive'
function frame(sequence: number, event: WorkbenchSemanticEvent, eventId = String(sequence)) {
  return createWorkbenchEnvelope({
    sessionId: session, sequence, eventId, event,
    source: { provider: 'acp', sourceId: eventId },
    provenance: { origin: 'local-observed', trust: 'authoritative' },
    recordedAt: '2026-10-01T00:00:00.000Z',
    coverage: [sequence, sequence],
  })
}

describe('replay-owned rows', () => {
  it('keeps old snapshots intact across parent arrival, role changes and late interaction replies', () => {
    const events = [
      frame(1, { type: 'tool.started', tool: { toolCallId: 'child', parentActivityId: 'parent' } }),
      frame(2, { type: 'interaction.requested', interactionId: 'a', request: { token: 'remove' } }),
      frame(3, { type: 'interaction.requested', interactionId: 'b' }),
      frame(4, { type: 'message.delta', role: 'assistant', parts: [{ kind: 'text', text: 'first' }] }),
      frame(5, { type: 'reasoning.delta', parts: [{ kind: 'thinking', text: 'thought' }] }),
      frame(6, { type: 'interaction.expired', interactionId: 'a' }),
      frame(7, { type: 'interaction.resolved', interactionId: 'b' }),
      frame(8, { type: 'interaction.resolved', interactionId: 'a', response: { ok: true } }),
      frame(9, { type: 'activity.started', activityId: 'parent', activity: { kind: 'process' } }),
      frame(10, { type: 'session.completed', stopReason: 'end_turn' }),
    ]
    const expected = events.reduce(reduceWorkbenchEvent, createWorkbenchDocument(session))
    expect(expected.activities[0]).toMatchObject({ id: 'child', orphan: false })
    expect(expected.interactions.map(row => row.id)).toEqual(['a', 'b'])
    expect(expected.interactions[0]).toMatchObject({ status: 'expired', request: { tokenRedacted: true }, response: { ok: true } })
    for (const cut of [0, 4, 6, 9]) {
      const initial = freezeDeepSnapshot(projectWorkbench(events.slice(0, cut), { initialDocument: createWorkbenchDocument(session) }).document)
      const before = JSON.stringify(initial)
      const replay = projectWorkbench(events.slice(cut), { initialDocument: initial }).document
      expect(replay).toEqual(expected)
      expect(JSON.stringify(initial)).toBe(before)
    }
  })

  it('patches both archived timeline entries when a diagnostic reuses a covered event id', () => {
    const first = frame(1, { type: 'message.started', role: 'assistant' }, 'shared')
    const notice = frame(2, { type: 'diagnostic.notice', level: 'warning', message: 'old id' }, 'shared')
    const expected = [first, notice].reduce(reduceWorkbenchEvent, createWorkbenchDocument(session))
    expect(expected.timeline.map(entry => entry.summary)).toEqual(['old id', 'old id'])
    expect(projectWorkbench([first, notice]).document).toEqual(expected)
    expect(projectWorkbench([notice], { initialDocument: projectWorkbench([first]).document }).document).toEqual(expected)
  })

  it('preserves the original array update rules on a restored snapshot with repeated interaction ids', () => {
    const initial = createWorkbenchDocument(session)
    const duplicate = { id: 'old', status: 'expired' as const, sequence: 1 }
    const restored = freezeDeepSnapshot({ ...initial, interactions: [duplicate, { ...duplicate, sequence: 2 }] })
    const late = frame(3, { type: 'interaction.resolved', interactionId: 'old', response: 'arrived' })
    const expected = reduceWorkbenchEvent(restored, late)
    expect(projectWorkbench([late], { initialDocument: restored }).document).toEqual(expected)
    expect(expected.interactions).toHaveLength(2)
  })

  it('tests sparse archived spans independently and merges both neighbors without changing the snapshot', () => {
    const original = [[1, 2], [6, 7], [12, 14]] as const
    const restored: WorkbenchDocument = freezeDeepSnapshot({ ...createWorkbenchDocument(session), appliedRanges: original })
    const spans = [[6, 7], [13, 13], [4, 5], [3, 3], [8, 11], [2, 13], [17, 17], [18, 20]] as const
    const events = spans.map((coverage, index) => ({
      ...frame(30 + index, { type: 'session.status-updated', status: 'running' }), coverage,
    }))
    const replay = projectWorkbench(events, { initialDocument: restored }).document
    expect(replay.appliedRanges).toEqual([[1, 14], [17, 20]])
    expect(replay.timeline.map(row => row.sequence)).toEqual([32, 33, 34, 36, 37])
    expect(replay).toEqual(events.reduce(reduceWorkbenchEvent, restored))
    expect(restored.appliedRanges).toEqual([[1, 2], [6, 7], [12, 14]])
  })
})
