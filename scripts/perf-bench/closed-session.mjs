// Run in a separate V8 process with node --expose-gc. The only references
// returned from the simulated workbench are weak, as after its view unmounts.
import { setImmediate as nextTurn } from 'node:timers/promises'
import { createWorkbenchRuntime } from '../../src/domains/workbench/workbenchRuntime.ts'
import { createWorkbenchDocument } from '../../src/domains/workbench/workbenchProjector.ts'
import { toSolidMessage } from '../../src/renderers/solid-workbench/solidWorkbenchProjectionSupport.ts'
import { createChatRowProjector } from '../../src/domains/chat/chatRowPipeline.ts'
import { prepareMessagesOf } from '../../src/domains/chat/messagePipeline.ts'
import { messageLookupsOf } from '../../src/domains/chat/messageLookups.ts'
import { reuseMessageListItems } from '../../src/domains/workbench/messageListPort.ts'

function openAndClose(count) {
  const document = createWorkbenchDocument('retention-probe')
  const runtime = createWorkbenchRuntime({
    document, sessionId: document.sessionId, status: 'ready', generating: false,
    generationStart: 0, tokenCount: 0, summary: null, tasks: [], availableModels: [],
    activeModel: '', availableModes: [], activeMode: 'default', canAttach: false, promptImage: false, error: null,
  })
  const messages = Array.from({ length: count }, (_, index) => ({
    id: String(index), segmentId: String(index), role: 'assistant', parts: [], content: 'message ' + index,
    identity: {}, source: { provider: 'example', sourceId: document.sessionId }, sequence: index + 1,
    running: false, time: '2026-11-30T00:00:00Z',
  }))
  runtime.applyDocument({ ...document, messages })
  const rows = runtime.getSnapshot().document.messages
  const view = rows.map(toSolidMessage)
  const projectRows = createChatRowProjector()
  const descriptors = projectRows(prepareMessagesOf(view), messageLookupsOf(view), undefined)
  const items = reuseMessageListItems([], descriptors)
  runtime.destroy()
  return [rows, view, descriptors, items].map(value => new WeakRef(value))
}

async function collectedHeap() {
  for (let pass = 0; pass < 4; pass++) {
    await nextTurn()
    global.gc()
  }
  return process.memoryUsage().heapUsed
}

if (typeof global.gc !== 'function') throw new Error('Run node --expose-gc scripts/perf-bench/closed-session.mjs')
const count = 50_000
openAndClose(1)
const baselineBytes = await collectedHeap()
const refs = openAndClose(count)
const afterBytes = await collectedHeap()
const retained = refs.map(ref => ref.deref() !== undefined)
console.log(JSON.stringify({ count, baselineBytes, afterBytes, deltaBytes: afterBytes - baselineBytes, retained }))
if (retained.some(Boolean)) process.exitCode = 1
